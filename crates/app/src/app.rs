use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSApplication;
use objc2_foundation::NSTimer;
use objc2_local_authentication::LAContext;
use proto::{ApplyTarget, ErrorCode, FillMode, HotkeyAction, KeyCombo, Request, Response};
use scene::project::{Control, Project, Property};
use scene::{bundle, page};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::oneshot;
use uuid::Uuid;
use workshop::search::Query;

use crate::download;
use crate::engine::scene::{Change, Manner};
use crate::engine::{Engine, Playback};
use crate::hotkey;
use crate::i18n::{self, Strings};
use crate::import;
use crate::media::probe;
use crate::media::{optimize, plan, thumb, transaction};
use crate::menu::{Menu, MenuAction, MenuState};
use crate::model::{FolderId, Item, ItemId, ItemKind, Library, LockAssignment, SPEEDS, Settings, apply_patch};
use crate::paths::{DirKind, Paths, Visibility};
use crate::platform::hotkeys::{DynamicHotkey, Hotkeys, RegisterError};
use crate::platform::observe::Observers;
use crate::platform::spaces::{self, SurfaceKey};
use crate::platform::system::{self, LoginItemStatus};
use crate::platform::{auth, cancel_timer, detect, schedule_timer};
use crate::process;
use crate::rules;
use crate::steam::{self, Work};
use crate::store;
use crate::tools;

mod direct_assignment;
mod direct_assignment_model;
pub(crate) mod display_inventory;
pub(crate) use direct_assignment::ScopedDestination;
mod persistence;
mod playlists;
mod privacy;
mod references;
#[cfg(any(test, feature = "staging-support"))]
pub(crate) mod staging_guard;
mod storage_control;
mod update_control;

pub use persistence::PersistenceStatus;
pub use playlists::visible_playlists;
pub use privacy::{visible_folders, visible_items};
pub use update_control::settle_update;
pub(crate) use update_control::{
    UpdateReadiness, UpdateReservation, production_update_source, release_update, reserve_update, update_readiness,
};

const GEOMETRY_POLL_SECONDS: f64 = 2.0;
const ICON_PX: usize = 128;
const VOLUME_STEP: f32 = 0.1;
const IDLE_POLL_SECONDS: f64 = 10.0;
const SAVE_DELAY: f64 = 0.5;
const UNLOCK_REASON: &str = "unlock private wallpaper folders";
const LOCKED: &str = "Unlock the private folders in LiveWall first.";
const INVALID_ITEM_ID: &str = "invalid item id";
const INVALID_FOLDER_ID: &str = "invalid folder id";
const NO_SUCH_ITEM: &str = "no such item";
const NO_SUCH_FOLDER: &str = "no such folder";
const NOT_CONVERTED: &str =
    "This Mac cannot play the file as it is. Optimize the wallpaper first, or check that the file still exists.";
const NO_OPTIMIZE_JOB: &str = "no optimize job for this item";
const BEING_CONVERTED: &str = "this wallpaper is being converted";
const SERIALIZATION_FAILED: &str = "serialization failed";
const SCENE_FILES: &str = "Wallpaper Engine files";
const NO_SCENE_FILES: &str = "This folder has no Wallpaper Engine files. Choose the “wallpaper_engine” folder.";
const NOT_SHOWABLE: &str = "LiveWall can’t show this wallpaper: it was removed, or it is a Windows app.";

pub enum Event {
    Request(Request, oneshot::Sender<Response>),
    StoragePlanReady {
        request: Uuid,
        signature: [u8; 32],
        outcome: Option<Result<crate::storage::MigrationPlan, crate::storage::StorageError>>,
        reply: oneshot::Sender<Response>,
    },
    StorageProgress {
        id: Uuid,
    },
    StorageMigrationDone {
        id: Uuid,
        outcome: Option<Result<crate::storage::StagedMigration, crate::storage::StorageError>>,
    },
    PersistenceRecovery,
    ToolsInstallDone {
        response: Response,
        reply: oneshot::Sender<Response>,
    },
    ReferenceReconcile,
    ReferenceTick,
    ReferenceChecked {
        key: references::ReferenceKey,
        result: references::Observed,
    },
    ReferenceImportDone {
        staged: Result<import::StagedReferences, import::ImportError>,
        folder: Option<FolderId>,
        reply: oneshot::Sender<Response>,
    },
    MakeManagedReady {
        key: references::ReferenceKey,
        staged: Result<import::StagedUserImport, import::ImportError>,
        reply: oneshot::Sender<Response>,
    },
    RelinkReady {
        key: references::ReferenceKey,
        staged: Result<import::StagedReferences, import::ImportError>,
        reply: oneshot::Sender<Response>,
    },
    LockImageReady {
        token: Uuid,
        expected: Option<crate::model::LockAssignment>,
        epoch: u64,
        staged: Result<import::StagedUserImport, import::ImportError>,
    },
    Quit,
    DisplayChanged,
    SpacesChanged,
    /// The displays could not be read completely, or a reading in between found them changed.
    DisplaysRetry,
    FrontmostChanged,
    DisplayAsleep(bool),
    LowPowerChanged,
    PowerSourceChanged,
    ThermalChanged,
    ScreensaverChanged(bool),
    SystemWake,
    CalendarClockChanged,
    PlaylistVideoEnded {
        token: ItemId,
    },
    OcclusionChanged,
    OcclusionSettled,
    WakeCheck {
        item: ItemId,
        token: ItemId,
    },
    GeometryTick,
    IdleTick,
    RotateTick {
        generation: Uuid,
    },
    UnlockResult {
        success: bool,
        epoch: u64,
    },
    VideoLoaded {
        item: ItemId,
        generation: ItemId,
    },
    GifTick {
        item: ItemId,
        token: u64,
    },
    WallpaperChanged {
        item: ItemId,
    },
    PageTick {
        item: ItemId,
        token: u64,
    },
    Pressed(bool),
    StillReady {
        item: ItemId,
        path: PathBuf,
        staged: tempfile::NamedTempFile,
    },
    StillFailed {
        path: String,
    },
    DesktopVerify,
    ScreenLocked,
    ScreenUnlocked,
    VideoUnloadTick {
        item: ItemId,
        generation: ItemId,
    },
    VideoFreezeReady {
        item: ItemId,
        generation: ItemId,
        frame: Option<crate::engine::still::Frame>,
    },
    CoverTick {
        item: ItemId,
        generation: ItemId,
    },
    TransitionDone {
        key: SurfaceKey,
        generation: ItemId,
    },
    Hotkey(HotkeyAction),
    DynamicHotkey(u32),
    Menu(MenuAction),
    ImportDone {
        staged: Result<import::StagedUserImport, import::ImportError>,
        folder: Option<FolderId>,
        visibility: Visibility,
        reply: oneshot::Sender<Response>,
    },
    ThumbnailReady(thumb::Rendered, thumb::CancelToken),
    OptimizeDone {
        item: ItemId,
        result: Result<transaction::Staged, String>,
    },
    RotateDone {
        item: ItemId,
        result: Result<transaction::Staged, String>,
        reply: oneshot::Sender<Response>,
    },
    DownloadImported {
        job: String,
        staged: import::StagedDownload,
    },
    DownloadFailed {
        reason: String,
    },
    WorkshopImported {
        job: String,
        staged: steam::StagedImport,
    },
    WorkshopFailed {
        reason: String,
    },
    SceneFilesReady,
    SaveLibrary,
    FileTaken {
        item: ItemId,
        name: String,
        folder: PathBuf,
        visibility: Visibility,
        token: Uuid,
        epoch: u64,
        result: Result<import::StagedExternalAsset, import::ImportError>,
    },
    SteamAccount {
        name: Option<String>,
    },
    Reply(Request, Response, Option<u64>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublicLiveTargetStatus {
    pub display: String,
    pub space: Option<String>,
    pub primary: bool,
    pub state: crate::engine::LiveTargetState,
    pub revision: crate::platform::multi_display::TopologyRevision,
}

pub(crate) struct DisplayLiveProjection {
    pub capture: Option<crate::platform::multi_display::Capture>,
    pub live: Option<Vec<PublicLiveTargetStatus>>,
}

#[allow(clippy::struct_excessive_bools)]
pub struct App {
    mtm: MainThreadMarker,
    paths: Paths,
    library: Library,
    settings: Settings,
    paused: bool,
    display_asleep: bool,
    screen_locked: bool,
    screensaver: bool,
    displays: usize,
    display_inventory: Rc<display_inventory::SharedDisplayInventory>,
    display_retry: display_inventory::Retry,
    low_power: bool,
    limited_power: bool,
    thermal_hot: bool,
    snapshot: rules::Snapshot,
    verdict: rules::Verdict,
    geometry_timer: Option<Retained<NSTimer>>,
    unlocked: bool,
    unlock_pending: Option<Retained<LAContext>>,
    unlock_epoch: u64,
    idle_timer: Option<Retained<NSTimer>>,
    rotation: playlists::Rotation,
    storage: storage_control::StorageControl,
    persistence: persistence::Persistence,
    update_control: update_control::UpdateControl,
    direct_assignment: direct_assignment::DirectAssignmentState,
    references: references::ReferenceWork,
    pending_imports: usize,
    pending_property_copies: usize,
    pending_tool_installs: usize,
    pending_property_assets: std::collections::HashMap<(ItemId, String), Uuid>,
    save_timer: Option<Retained<NSTimer>>,
    engine: Engine,
    nap: system::AppNap,
    _observers: Option<Observers>,
    #[cfg(feature = "staging-support")]
    staging_profile: Option<Arc<crate::staging::VerifiedProfile>>,
    hotkeys: Hotkeys,
    hotkey_failures: std::collections::BTreeMap<HotkeyAction, String>,
    strings: Strings,
    menu: Menu,
    handle: tokio::runtime::Handle,
    optimize: Arc<optimize::Queue>,
    downloads: Arc<download::Queue>,
    workshop: Arc<steam::Queue>,
    pending_downloads: Arc<crate::jobs::PendingDownloads>,
    pending_thumbnails: RefCell<thumb::Queue>,
    artwork_counters_enabled: bool,
    shown_status: Option<WallpaperStatus>,
    shown_live_status: Option<Vec<PublicLiveTargetStatus>>,
    previewing: Option<ItemId>,
    rotating: std::collections::HashSet<ItemId>,
    item_hotkey_failures: std::collections::BTreeMap<ItemId, String>,
    playlist_hotkey_failures: std::collections::BTreeMap<crate::model::PlaylistId, String>,
    shortcut_recording: bool,
    stopped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Still,
    Playing,
    Paused,
    Unloaded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    On,
    AllMuted,
    ItemMuted,
    Preview { here: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallpaperStatus {
    pub state: PlayState,
    pub reason: Option<PauseReason>,
    pub sound: Option<Sound>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseReason {
    key: &'static str,
    brief: &'static str,
    arg: Option<String>,
}

impl PauseReason {
    fn new(key: &'static str, brief: &'static str, arg: Option<String>) -> Self {
        return Self { key, brief, arg };
    }

    fn from_cause(cause: &rules::Cause) -> Self {
        let (key, brief) = match cause {
            rules::Cause::DisplayAsleep => ("Display asleep", "display asleep"),
            rules::Cause::ScreenLocked => ("Screen locked", "screen locked"),
            rules::Cause::Screensaver => ("Screen saver is running", "screen saver"),
            rules::Cause::Occluded => ("Desktop is hidden", "desktop hidden"),
            rules::Cause::Thermal => ("Mac is running hot", "Mac is hot"),
            rules::Cause::LowPower => ("Low Power Mode is on", "Low Power Mode"),
            rules::Cause::Fullscreen => ("An app is in fullscreen", "full screen"),
            rules::Cause::Coverage => ("Desktop covered by windows", "covered"),
            rules::Cause::Focus => ("Another app is focused", "app focused"),
            rules::Cause::App(bundle) => return Self::new("App rule: %@", "", Some(app_name(bundle))),
        };
        return Self::new(key, brief, None);
    }

    pub fn brief(&self) -> String {
        return self.arg.clone().unwrap_or_else(|| self.brief.to_string());
    }

    fn args(&self) -> Vec<i18n::Arg> {
        return self.arg.iter().cloned().map(i18n::Arg::Text).collect();
    }

    pub fn localized(&self) -> String {
        return i18n::trf(self.key, &self.args());
    }

    pub fn english(&self) -> String {
        return i18n::substitute(self.key, &self.args());
    }

    pub fn text(&self, strings: &Strings) -> String {
        return strings.format("Paused: %@", &[i18n::Arg::Text(strings.format(self.key, &self.args()))]);
    }
}

fn discard_media(paths: &Paths, item: &Item) {
    if let Some(file) = [Visibility::Public, Visibility::Private]
        .into_iter()
        .find_map(|visibility| paths.managed_item_path(item, visibility).ok())
    {
        if item.kind == ItemKind::Web {
            if let Err(error) = std::fs::remove_dir_all(&file) {
                tracing::warn!(%error,"cannot delete owned page folder");
            }
            crate::engine::page::forget(item.id);
        } else {
            remove_quietly(&file);
        }
    }
    discard_thumbnails(paths, item.id);
}

#[derive(PartialEq, Eq)]
struct RemovalSource {
    path: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    mode: u32,
}
fn removal_source_proof(paths: &Paths, item: &Item, visibility: Visibility) -> Option<RemovalSource> {
    use std::os::unix::fs::MetadataExt;
    let path = paths.managed_item_path(item, visibility).ok()?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    Some(RemovalSource {
        path,
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.len(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        mode: meta.mode(),
    })
}

// Delete only the prior manifest's exact verified managed source. References
// always retain their external bytes; unavailable/forged rows are removed as
// metadata only. Never infer ownership from a filename in the other visibility.
fn cleanup_removed_media(paths: &Paths, item: &Item, visibility: Visibility) -> bool {
    let mut retained_media = false;
    if !item.is_external() {
        match paths.managed_item_path(item, visibility) {
            Ok(file) => {
                let result = if item.kind == ItemKind::Web {
                    std::fs::remove_dir_all(&file)
                } else {
                    std::fs::remove_file(&file)
                };
                if let Err(error) = result
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(%error,"removed wallpaper bytes retained after manifest commit");
                    retained_media = true;
                }
                if item.kind == ItemKind::Web {
                    crate::engine::page::forget(item.id);
                }
            }
            Err(_) => {
                // An absent source needs no cleanup. An unverified path must
                // never be deleted, including aliases to another owned item.
                retained_media =
                    !std::fs::symlink_metadata(&item.path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            }
        }
    }
    retained_media
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
struct RemoveReport {
    removed: usize,
    retained_media: usize,
    retained_cache: usize,
}

/// Do not disclose whether the unselectable actual origin is a protected
/// typed assignment, legacy playlist, or retained surface. The typed
/// getter is not evaluated when the entire playback projection is sealed.
fn unavailable_legacy_selection(protected: bool, typed: impl FnOnce() -> bool) -> Response {
    if protected {
        return Response::err(ErrorCode::Locked, LOCKED);
    }
    let reason = if typed() {
        "This display has a wallpaper of its own, so there is nothing to switch."
    } else {
        "macOS does not name this desktop now. Choose Default Wallpaper."
    };
    Response::err(ErrorCode::Busy, reason)
}

/// The desktops that can be chosen by their name. The first one has an empty name.
fn unique_primary_spaces(known: &[String]) -> BTreeSet<&str> {
    let mut keys = BTreeMap::new();
    for space in known.iter().map(String::as_str).filter(|space| *space != spaces::ALL_SPACES) {
        keys.entry(space).and_modify(|unique| *unique = false).or_insert(true);
    }
    keys.into_iter().filter_map(|(space, unique)| unique.then_some(space)).collect()
}

fn primary_target_admission(
    target: &ApplyTarget,
    everywhere: bool,
    known: &[String],
) -> Result<(), (ErrorCode, &'static str)> {
    match target {
        ApplyTarget::Default => Ok(()),
        ApplyTarget::Space { .. } if everywhere => {
            Err((ErrorCode::Invalid, "Choose Default Wallpaper to change all desktops."))
        }
        ApplyTarget::Space { space } if unique_primary_spaces(known).contains(space.as_str()) => Ok(()),
        ApplyTarget::Space { .. } => Err((ErrorCode::NotFound, "No such desktop.")),
    }
}

fn playback_origin(library: &Library, scope: &crate::engine::LiveScope) -> Option<ApplyTarget> {
    use crate::model::scoped_assignment::BindingOrigin;
    match scope.binding(library).origin {
        BindingOrigin::Global => Some(ApplyTarget::Default),
        BindingOrigin::LegacySpace(space) => Some(ApplyTarget::Space { space: space.to_owned() }),
        BindingOrigin::Display(_) | BindingOrigin::VerifiedSpace(..) => None,
    }
}

/// Where the wallpapers of these desktops are set, each place once. One chosen for a display has no controls here.
fn active_legacy_targets<'a>(
    library: &Library,
    scopes: impl IntoIterator<Item = &'a crate::engine::LiveScope>,
) -> Vec<ApplyTarget> {
    let mut targets = Vec::new();
    for scope in scopes {
        let Some(target) = playback_origin(library, scope) else { continue };
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}

/// A request from outside that names a desktop. One that was added a moment ago is not known yet.
fn explicit_legacy_space_request(request: &Request) -> Option<&ApplyTarget> {
    match request {
        Request::Apply { target: target @ ApplyTarget::Space { .. }, .. }
        | Request::ApplyBoth { target: target @ ApplyTarget::Space { .. }, everywhere: false, .. }
        | Request::PlaylistAssign { target: target @ ApplyTarget::Space { .. }, everywhere: false, .. } => Some(target),
        _ => None,
    }
}

fn lock_candidate(library: &Library, assignment: Option<LockAssignment>) -> Library {
    let mut next = library.clone();
    next.placement.lock = assignment;
    next
}

fn removal_candidate(library: &Library, ids: &[ItemId], unlocked: bool) -> Library {
    let mut next = library.clone();
    next.remove_items_from_manifest(ids);
    playlists::repair_assignments(&mut next, unlocked);
    next
}

fn discard_thumbnails(paths: &Paths, item: ItemId) {
    for visibility in [Visibility::Public, Visibility::Private] {
        if let Err(error) = thumb::discard_owned(paths, visibility, item) {
            tracing::warn!(%error,"cannot discard owned thumbnail cache");
        }
    }
}

fn remove_quietly(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(%error, path = %path.display(), "cannot delete removed wallpaper file"),
    }
}

fn app_name(bundle: &str) -> String {
    if crate::staging_active() {
        return bundle.to_string();
    }
    return objc2_app_kit::NSWorkspace::sharedWorkspace()
        .runningApplications()
        .to_vec()
        .into_iter()
        .find(|application| application.bundleIdentifier().is_some_and(|id| id.to_string() == bundle))
        .and_then(|application| application.localizedName())
        .map_or_else(|| bundle.to_string(), |name| name.to_string());
}

impl App {
    #[cfg(feature = "test-support")]
    pub fn new(paths: &Paths, mtm: MainThreadMarker) -> (Self, Vec<store::Warning>) {
        let (library, library_warning) = store::load::<Library>(&paths.library_file());
        Self::from_parts(
            paths,
            mtm,
            library,
            library_warning,
            storage_control::StorageControl::new(None, Uuid::new_v4()),
            #[cfg(feature = "staging-support")]
            None,
        )
    }

    pub fn from_startup(
        startup: crate::control::Startup,
        control: Arc<crate::control::ControlLock>,
        mtm: MainThreadMarker,
    ) -> (Self, Vec<store::Warning>) {
        assert!(!crate::staging_active(), "Staging must use its validated startup constructor.");
        let crate::control::Startup { paths, library, owner, .. } = startup;
        Self::from_parts(
            &paths,
            mtm,
            library,
            None,
            storage_control::StorageControl::new(Some(control), owner),
            #[cfg(feature = "staging-support")]
            None,
        )
    }

    #[cfg(feature = "staging-support")]
    pub fn from_staging(
        startup: crate::control::Startup,
        control: Arc<crate::control::ControlLock>,
        mtm: MainThreadMarker,
        profile: Arc<crate::staging::VerifiedProfile>,
    ) -> std::io::Result<(Self, Vec<store::Warning>)> {
        profile.verify_current()?;
        let binding = crate::control::StagingBinding::from_profile(&profile)?;
        if crate::staging::active_profile().is_none_or(|active| !Arc::ptr_eq(active, &profile))
            || startup.staging != Some(binding)
            || startup.paths.control_dir() != profile.data()
            || control.root() != profile.data()
        {
            return Err(std::io::Error::other("Missing verified staging startup authority."));
        }
        control.verify()?;
        Ok(Self::from_parts(
            &startup.paths,
            mtm,
            startup.library,
            None,
            storage_control::StorageControl::new(Some(control), startup.owner),
            Some(profile),
        ))
    }

    pub fn is_staging(&self) -> bool {
        #[cfg(feature = "staging-support")]
        {
            self.staging_profile.is_some()
        }
        #[cfg(not(feature = "staging-support"))]
        {
            false
        }
    }

    fn staging_forbidden(&self) -> Option<Response> {
        self.is_staging()
            .then(|| Response::err(ErrorCode::Invalid, "This operation is unavailable in isolated update staging."))
    }

    fn verify_staging_paths(&self) -> bool {
        #[cfg(feature = "staging-support")]
        if let Some(profile) = &self.staging_profile {
            return self.paths.control_dir() == profile.data()
                && crate::staging::active_profile().is_some_and(|active| Arc::ptr_eq(active, profile))
                && profile.verify_paths().is_ok();
        }
        !self.is_staging()
    }

    fn staging_request_guard(&self, request: &Request) -> Option<Response> {
        if !self.is_staging() {
            return None;
        }
        #[cfg(feature = "staging-support")]
        if let Some(profile) = &self.staging_profile {
            if profile.verify_paths().is_err() {
                self.enter_persistence_recovery();
                if matches!(request, Request::Quit | Request::Lock | Request::PersistenceGet) {
                    return None;
                }
                return Some(Response::err(ErrorCode::Busy, persistence::RECOVERY_REQUIRED));
            }
            if !staging_guard::request_allowed(request) {
                return self.staging_forbidden();
            }
            if let Request::LibraryAdd { paths, .. } = request
                && (!self.settings.copy_added_files
                    || paths.is_empty()
                    || paths.iter().any(|path| !staging_guard::source_allowed(std::path::Path::new(path))))
            {
                return self.staging_forbidden();
            }
        }
        #[cfg(not(feature = "staging-support"))]
        let _ = request;
        None
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one shared ordered startup with explicit native or verified staging adapters"
    )]
    fn from_parts(
        paths: &Paths,
        mtm: MainThreadMarker,
        mut library: Library,
        library_warning: Option<store::Warning>,
        storage: storage_control::StorageControl,
        #[cfg(feature = "staging-support")] staging_profile: Option<Arc<crate::staging::VerifiedProfile>>,
    ) -> (Self, Vec<store::Warning>) {
        let staging = crate::staging_active();
        let normalized_playlists = library.normalize_playlists();
        let (mut settings, settings_warning) = storage.load_settings(&paths.settings_file(), staging);
        let settings_recovery = settings_warning.as_ref().is_some_and(|warning| warning.backup.is_none());
        settings.normalize();
        if !staging {
            settings.launch_at_login = matches!(system::login_item_status(), LoginItemStatus::Enabled);
        }
        let warnings = library_warning.into_iter().chain(settings_warning).collect();

        let language =
            i18n::select_language(settings.language, &if staging { Vec::new() } else { system::preferred_languages() });
        i18n::set_active(language);
        let strings = Strings::new(language);
        let (hotkeys, hotkey_failures) =
            if staging { (Hotkeys::disabled(), BTreeMap::new()) } else { register_all(&settings.hotkeys) };
        let unlocked = !staging && test_unlocked();
        let menu = Menu::install(
            mtm,
            &MenuState {
                title: None,
                paused: false,
                status: None,
                muted: settings.muted,
                launch_at_login: settings.launch_at_login,
            },
            &strings,
        );

        let handle = tokio::runtime::Handle::current();
        let optimize = Arc::new(optimize::Queue::new(&handle));
        let downloads = Arc::new(download::Queue::new(handle.clone()));
        let workshop = Arc::new(steam::Queue::new(handle.clone(), settings.scenes.steam_account.clone()));
        let artifact_owner = storage.conversion_owner();
        // Nothing is read before the settings and the state of the screen are known.
        let display_inventory = Rc::new(display_inventory::SharedDisplayInventory::new());
        #[cfg(feature = "staging-support")]
        let engine = if let Some(profile) = &staging_profile {
            Engine::staging(mtm, paths, artifact_owner, profile, Rc::clone(&display_inventory))
        } else {
            Engine::new(mtm, paths, artifact_owner, Rc::clone(&display_inventory))
        };
        #[cfg(not(feature = "staging-support"))]
        let engine = Engine::new(mtm, paths, artifact_owner, Rc::clone(&display_inventory));
        let mut app = Self {
            mtm,
            paused: false,
            display_asleep: false,
            screen_locked: false,
            screensaver: false,
            displays: if staging { 0 } else { system::online_display_count() },
            display_inventory,
            display_retry: display_inventory::Retry::default(),
            low_power: !staging && system::low_power_mode(),
            limited_power: !staging && crate::platform::power::limited(),
            thermal_hot: !staging && system::thermal_hot(),
            snapshot: rules::Snapshot::default(),
            verdict: rules::Verdict::default(),
            geometry_timer: None,
            unlocked,
            unlock_pending: None,
            unlock_epoch: 0,
            idle_timer: None,
            rotation: playlists::Rotation::default(),
            storage,
            persistence: persistence::Persistence::default(),
            update_control: update_control::UpdateControl::default(),
            direct_assignment: direct_assignment::DirectAssignmentState::default(),
            references: references::ReferenceWork::default(),
            pending_imports: 0,
            pending_property_copies: 0,
            pending_tool_installs: 0,
            pending_property_assets: std::collections::HashMap::new(),
            save_timer: None,
            library,
            settings,
            engine,
            nap: system::AppNap::new(),
            _observers: (!staging).then(|| Observers::install(mtm)),
            #[cfg(feature = "staging-support")]
            staging_profile,
            hotkeys,
            hotkey_failures,
            strings,
            menu,
            handle,
            optimize,
            downloads,
            workshop,
            pending_downloads: Arc::default(),
            pending_thumbnails: RefCell::default(),
            artwork_counters_enabled: thumb::counter_profile(paths),
            shown_status: None,
            shown_live_status: None,
            previewing: None,
            rotating: std::collections::HashSet::new(),
            item_hotkey_failures: std::collections::BTreeMap::new(),
            playlist_hotkey_failures: std::collections::BTreeMap::new(),
            shortcut_recording: false,
            stopped: false,
            paths: paths.clone(),
        };
        app.validate_startup_sources();
        if settings_recovery {
            app.enter_persistence_recovery();
            app.freeze_persistence();
        }
        if !app.mutation_busy() {
            let save_needed = app.repair_playlist_assignments() || normalized_playlists;
            if save_needed {
                app.persist_library_checked();
            }
        }
        app.refresh_wallpaper_tint();
        app.register_item_hotkeys();
        app.sync_playlist_hotkeys();
        app.refresh_scene_files();
        app.verdict = rules::evaluate(&app.detect(), &rules::Config::from_settings(&app.settings));
        app.refresh_display_inventory(false);
        app.sync(false);
        app.refresh_rules();
        app.sync_idle_timer();
        return (app, warnings);
    }

    #[allow(clippy::too_many_lines)]
    fn handle(&mut self, event: Event) {
        match event {
            Event::Quit => self.shutdown(),
            Event::Request(request, reply) => self.request(request, reply, true),
            Event::StoragePlanReady { request, signature, outcome, reply } => {
                self.finish_storage_plan(request, signature, outcome, reply);
            }
            Event::StorageProgress { id } => self.storage_progress(id),
            Event::StorageMigrationDone { id, outcome } => self.finish_storage_migration(id, outcome),
            Event::PersistenceRecovery => {
                self.freeze_persistence();
                self.refresh_display_inventory(true);
            }
            Event::ToolsInstallDone { response, reply } => {
                self.pending_tool_installs = self.pending_tool_installs.saturating_sub(1);
                let _ = reply.send(response);
                crate::ui::changed();
            }
            Event::ReferenceReconcile => self.reconcile_reference_changes(),
            Event::ReferenceTick => self.refresh_active_references(),
            Event::ReferenceChecked { key, result } => {
                if !self.reference_checked(&key, result) {
                    return;
                }
            }
            Event::ReferenceImportDone { staged, folder, reply } => {
                self.pending_imports = self.pending_imports.saturating_sub(1);
                let response = self.finish_reference_import(staged, folder);
                let _ = reply.send(response);
            }
            Event::MakeManagedReady { key, staged, reply } => self.finish_make_managed(&key, staged, reply),
            Event::RelinkReady { key, staged, reply } => self.finish_relink(&key, staged, reply),
            Event::LockImageReady { token, expected, epoch, staged } => {
                self.finish_lock_image(token, expected, epoch, staged);
            }
            Event::Hotkey(action) => self.run_hotkey(action),
            Event::DynamicHotkey(id) => match self.hotkeys.dynamic_for(id) {
                Some(DynamicHotkey::Item(item)) => self.toggle_item(item),
                Some(DynamicHotkey::Playlist(playlist)) => self.run_playlist_hotkey(playlist),
                None => {}
            },
            Event::Menu(action) => self.run_menu(action),
            Event::ImportDone { staged, folder, visibility, reply } => {
                self.pending_imports = self.pending_imports.saturating_sub(1);
                let response = match staged {
                    Ok(staged) => self.finish_import(staged, folder, visibility),
                    Err(error) => error.response(),
                };
                let _ = reply.send(response);
            }
            Event::ThumbnailReady(rendered, token) => {
                self.finish_thumbnail(rendered, &token);
                return;
            }
            Event::OptimizeDone { item, result } => self.finish_optimize(item, result),
            Event::RotateDone { item, result, reply } => {
                let response = self.finish_rotate(item, result);
                let _ = reply.send(response);
            }
            Event::DownloadImported { job, staged } => self.finish_download_import(&job, staged),
            Event::DownloadFailed { reason } => crate::ui::download_failed(&reason),
            Event::WorkshopImported { job, staged } => self.finish_workshop_import(&job, staged),
            Event::WorkshopFailed { reason } => crate::ui::workshop_failed(&reason),
            Event::SceneFilesReady => {
                self.refresh_scene_files();
                self.reapply();
                crate::ui::changed();
            }
            Event::SaveLibrary => {
                cancel_timer(self.save_timer.take());
                if !self.mutation_busy() {
                    self.persist_library();
                    self.engine.refresh_desktop(&self.library, false);
                }
            }
            Event::FileTaken { item, name, folder, visibility, token, epoch, result } => {
                self.pending_property_copies = self.pending_property_copies.saturating_sub(1);
                crate::ui::changed();
                let key = (item, name.clone());
                if self.pending_property_assets.get(&key) != Some(&token) {
                    return;
                }
                self.pending_property_assets.remove(&key);
                let response = (|| -> Result<(), Response> {
                    if self.storage_guard().is_some()
                        || self.unlock_epoch != epoch
                        || (visibility == Visibility::Private && !self.unlocked)
                    {
                        return Err(Response::err(ErrorCode::Locked, LOCKED));
                    }
                    let entry = self
                        .library
                        .items
                        .iter()
                        .find(|entry| entry.id == item && self.library.visibility(entry) == visibility)
                        .ok_or_else(|| Response::err(ErrorCode::Invalid, "Wallpaper changed; try again."))?;
                    let current = self.paths.managed_item_path(entry, visibility).map_err(|_| {
                        Response::err(ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it.")
                    })?;
                    if current != folder {
                        return Err(Response::err(ErrorCode::Invalid, "Wallpaper changed; try again."));
                    }
                    let (project, _) = self.project(item)?;
                    if !project.properties.iter().any(|property| property.name == name && property.is_given()) {
                        return Err(Response::err(ErrorCode::Invalid, "The wallpaper setting changed; try again."));
                    }
                    let staged = result.map_err(import::ImportError::response)?;
                    let value = Value::String(staged.publish(&current).map_err(import::ImportError::response)?);
                    if let Err(error) = self.set_property(item, &name, Some(value.clone())) {
                        if !self.persistence_status().library_dirty && !self.persistence.recovery_required() {
                            page::discard(&current, &value);
                        }
                        return Err(error);
                    }
                    Ok(())
                })();
                if let Err(response) = response
                    && let proto::ResponseBody::Err(error) = response.body
                {
                    crate::ui::file_failed(&error.message);
                }
            }
            Event::SteamAccount { name } => {
                if self.update_install_reserved() {
                    // Readiness checked the queue's account against settings.
                    // Never let an unexpected queued result write under Install.
                    return;
                }
                if self.settings.scenes.steam_account != name {
                    self.settings.scenes.steam_account = name;
                    self.persist_settings();
                }
            }
            Event::Reply(request, response, serial) => crate::ui::reply(&request, &response, serial),
            Event::UnlockResult { success, epoch } => self.finish_unlock(success, epoch),
            Event::IdleTick => self.idle_tick(),
            Event::RotateTick { generation } => self.rotate_tick(generation),
            Event::PlaylistVideoEnded { token } => self.playlist_video_ended(token),
            Event::CalendarClockChanged => self.calendar_clock_changed(),
            Event::VideoLoaded { item, generation } => {
                let playback = self.playback();
                if !self.engine.on_video_loaded(item, generation, &self.library, &playback) {
                    return;
                }
                self.refresh_power();
                self.publish_status();
                self.publish_live_projection();
            }
            // Ordinary GIF frames change no status. A terminal generation
            // failure is a real state change and publishes once.
            Event::GifTick { item, token } => {
                if self.engine.on_gif_tick(item, token) {
                    let playback = self.playback();
                    self.engine.refresh_playback(&self.library, &playback);
                    self.refresh_power();
                    self.publish_status();
                    self.publish_live_projection();
                }
                return;
            }
            Event::Pressed(down) => self.engine.press(down),
            Event::PageTick { item, token } => {
                self.engine.on_page_tick(item, token);
                return;
            }
            Event::WallpaperChanged { item } => {
                if self.persistence.privacy_recovery_required() {
                    return;
                }
                let change = self.engine.on_changed(item);
                if matches!(change, Change::First | Change::Pictured) {
                    self.engine.refresh_desktop(&self.library, false);
                }
                if !matches!(change, Change::First | Change::Failed) {
                    return;
                }
                // An instant scene/web transition retires its previous node without a timer.
                let playback = self.playback();
                self.engine.refresh_playback(&self.library, &playback);
                self.refresh_power();
                self.publish_status();
                self.publish_live_projection();
                crate::ui::changed();
            }
            Event::StillReady { item, path, staged } => {
                if self.persistence.recovery_required() || !self.verify_persistence_owner() {
                    self.engine.on_still_failed(&path.to_string_lossy());
                    return;
                }
                self.engine.on_still_ready(item, &path, staged, &self.library);
                self.publish_status();
                crate::ui::changed();
            }
            Event::StillFailed { path } => self.engine.on_still_failed(&path),
            Event::DesktopVerify => {
                if !self.persistence.recovery_required() && self.verify_persistence_owner() {
                    self.engine.on_desktop_verify();
                }
            }
            Event::CoverTick { item, generation } => {
                if !self.engine.on_cover_tick(item, generation) {
                    return;
                }
                let playback = self.playback();
                self.engine.refresh_playback(&self.library, &playback);
                self.refresh_power();
                self.publish_status();
                self.publish_live_projection();
            }
            Event::VideoUnloadTick { item, generation } => {
                let playback = self.playback();
                if !self.engine.on_unload_tick(item, generation, &self.library, &playback) {
                    return;
                }
                self.publish_status();
                self.publish_live_projection();
            }
            Event::VideoFreezeReady { item, generation, frame } => {
                let playback = self.playback();
                self.engine.on_video_frozen(item, generation, frame, &self.library, &playback);
                self.publish_status();
                self.publish_live_projection();
                crate::ui::changed();
            }
            Event::TransitionDone { key, generation } => {
                if !self.engine.on_transition_done(&key, generation) {
                    return;
                }
                let playback = self.playback();
                self.engine.refresh_playback(&self.library, &playback);
                self.refresh_power();
                self.publish_status();
                self.publish_live_projection();
            }
            Event::WakeCheck { item, token } => self.engine.on_wake_check(item, token, &self.library),
            Event::DisplayChanged => self.on_display_changed(),
            Event::SpacesChanged => {
                self.refresh_display_inventory(false);
                self.sync(true);
                self.refresh_rules();
            }
            Event::DisplaysRetry => {
                self.read_displays(false);
                self.sync(false);
                self.refresh_rules();
            }
            Event::DisplayAsleep(asleep) => self.on_display_asleep(asleep),
            Event::PowerSourceChanged => {
                let limited = crate::platform::power::limited();
                if std::mem::replace(&mut self.limited_power, limited) != limited {
                    self.refresh_rules();
                }
            }
            Event::LowPowerChanged => {
                self.low_power = system::low_power_mode();
                self.limited_power = crate::platform::power::limited();
                self.refresh_rules();
            }
            Event::ThermalChanged => {
                self.thermal_hot = system::thermal_hot();
                self.refresh_rules();
            }
            Event::ScreensaverChanged(active) => self.on_screensaver(active),
            Event::OcclusionChanged => {
                if self.engine.on_occlusion_changed() {
                    self.refresh_rules();
                }
            }
            Event::OcclusionSettled => {
                if self.engine.on_occlusion_settled() {
                    self.refresh_rules();
                }
            }
            Event::ScreenLocked => self.on_screen_locked(),
            Event::ScreenUnlocked => self.on_screen_unlocked(),
            Event::SystemWake => {
                self.engine.suspend_native();
                self.refresh_display_inventory(true);
                self.sync_after_session_return();
                self.limited_power = crate::platform::power::limited();
                self.refresh_rules();
                if !self.persistence.privacy_recovery_required() {
                    self.calendar_clock_changed();
                    self.engine.on_wake();
                }
            }
            Event::FrontmostChanged | Event::GeometryTick => self.refresh_rules(),
        }
        self.sync_menu();
    }

    fn on_display_changed(&mut self) {
        // Also sent when a display that has been there all along changes in some way.
        let displays = system::online_display_count();
        let connected = displays > std::mem::replace(&mut self.displays, displays).max(1);
        if self.settings.privacy.lock_on_display && connected {
            // First, so that nothing private gets to the new display.
            self.lock();
        }
        self.refresh_display_inventory(false);
        self.sync(false);
        self.refresh_rules();
    }

    fn on_display_asleep(&mut self, asleep: bool) {
        self.display_asleep = asleep;
        self.refresh_display_inventory(asleep);
        if asleep {
            self.engine.suspend_native();
            self.lock_with_screen();
        } else {
            self.sync_after_session_return();
        }
        self.refresh_rules();
        if !asleep && !self.persistence.privacy_recovery_required() {
            self.calendar_clock_changed();
            self.engine.on_wake();
        }
    }

    fn on_screensaver(&mut self, active: bool) {
        self.screensaver = active;
        self.refresh_display_inventory(active);
        if active {
            self.engine.suspend_native();
            self.lock_with_screen();
        } else {
            self.sync_after_session_return();
        }
        self.refresh_rules();
    }

    fn on_screen_locked(&mut self) {
        self.screen_locked = true;
        self.refresh_display_inventory(true);
        self.engine.suspend_native();
        self.lock_with_screen();
        self.engine.on_lock();
        self.refresh_rules();
    }

    fn lock_with_screen(&mut self) {
        if self.settings.privacy.lock_on_screen_lock {
            self.lock();
        }
    }

    fn on_screen_unlocked(&mut self) {
        self.screen_locked = false;
        self.refresh_display_inventory(false);
        if self.persistence.privacy_recovery_required() {
            return;
        }
        self.sync_after_session_return();
        self.engine.on_unlock(&self.library);
        self.refresh_rules();
        self.engine.on_wake();
    }
    fn sync_after_session_return(&mut self) {
        if !self.is_staging()
            && !self.mutation_busy()
            && !self.stopped
            && !self.display_asleep
            && !self.screen_locked
            && !self.screensaver
        {
            self.sync(false);
        } else {
            self.publish_live_projection();
        }
    }

    fn request(&mut self, request: Request, reply: oneshot::Sender<Response>, wire: bool) {
        if let Some(error) = self.staging_request_guard(&request) {
            let _ = reply.send(error);
            return;
        }
        if self.persistence.privacy_recovery_required() && !request.allowed_during_privacy_recovery() {
            let _ = reply.send(Response::err(ErrorCode::Busy, persistence::PRIVACY_RECOVERY_REQUIRED));
            return;
        }
        if !storage_control::request_allowed(&request)
            && let Some(error) = self.storage_guard()
        {
            let _ = reply.send(error);
            return;
        }
        if !update_control::request_allowed(&request)
            && let Some(error) = self.update_mutation_guard()
        {
            let _ = reply.send(error);
            return;
        }
        if wire && let Some(target) = explicit_legacy_space_request(&request) {
            let denied = self.deny(&request).or_else(|| {
                self.displays_unchanged();
                self.validate_primary_target(target, false).err()
            });
            if let Some(error) = denied {
                let _ = reply.send(error);
                return;
            }
        }
        match request {
            Request::StoragePlan { parent } => self.start_storage_plan(parent, reply),
            Request::LibraryMakeManaged { id, consent } => self.start_make_managed(&id, consent, reply),
            Request::LibraryRelink { id, path } => self.start_relink(&id, path, reply),
            Request::LibraryAdd { paths, folder } => self.start_import(paths, folder.as_deref(), reply),
            Request::Probe { path } => self.start_probe(path, reply),
            Request::Tools => self.start_tools(reply),
            Request::ToolsInstall { tool, consent } => self.start_tools_install(&tool, consent, reply),
            Request::Download { url, consent } => self.start_download(url, consent, reply),
            Request::Rotate { id, turns } => self.start_rotate(&id, turns, reply),
            Request::WorkshopSearch { text, kind, category, sort, mature, page } => {
                if mature && !self.settings.workshop_show_mature_results {
                    let _ = reply
                        .send(Response::err(ErrorCode::Invalid, "Enable mature Workshop results in Settings first."));
                    return;
                }
                let query = Query { text, kind, category, sort, mature, page };
                self.reply_with(reply, async move {
                    return match steam::find(&query).await {
                        Ok(page) => ok(&page),
                        Err(message) => Response::err(ErrorCode::Internal, message),
                    };
                });
            }
            Request::WorkshopDownload { item, consent, again, folder } => {
                self.start_workshop_download(&item, consent, again, folder.as_deref(), reply);
            }
            other => {
                let response = self.dispatch(&other);
                let _ = reply.send(response);
            }
        }
    }

    fn reply_with(&self, reply: oneshot::Sender<Response>, work: impl Future<Output = Response> + Send + 'static) {
        self.handle.spawn(async move {
            let _ = reply.send(work.await);
        });
    }

    pub fn submit(&mut self, request: Request) {
        self.submit_ui(request, None);
    }

    pub fn submit_workshop_search(&mut self, request: Request, serial: u64) {
        self.submit_ui(request, Some(serial));
    }

    // The local UI attempt is an echo token, not part of the public IPC protocol.
    fn submit_ui(&mut self, request: Request, serial: Option<u64>) {
        let echo = request.clone();
        self.submit_with_reply(request, move |response| post(Event::Reply(echo, response, serial)));
    }

    pub(crate) fn submit_with_reply(&mut self, request: Request, done: impl FnOnce(Response) + Send + 'static) {
        let (reply, receiver) = oneshot::channel();
        self.request(request, reply, false);
        self.handle.spawn(async move {
            if let Ok(response) = receiver.await {
                done(response);
            }
        });
    }

    fn start_import(&mut self, paths: Vec<String>, folder: Option<&str>, reply: oneshot::Sender<Response>) {
        #[cfg(feature = "staging-support")]
        if self.is_staging()
            && (!self.settings.copy_added_files
                || paths.is_empty()
                || paths.iter().any(|path| !staging_guard::source_allowed(std::path::Path::new(path))))
        {
            let _ = reply.send(self.staging_forbidden().expect("staging"));
            return;
        }
        if let Some(error) = self.media_mutation_guard() {
            let _ = reply.send(error);
            return;
        }
        let folder = match folder.map(parse_folder).transpose() {
            Ok(folder) => folder,
            Err(response) => {
                let _ = reply.send(response);
                return;
            }
        };
        let visibility = match import_destination(&self.library, self.unlocked, folder) {
            Ok(visibility) => visibility,
            Err((code, message)) => {
                let _ = reply.send(Response::err(code, message));
                return;
            }
        };
        // Capture the copy/reference preference and exact destination now;
        // neither changes the interpretation of a pending async import.
        let copy = self.settings.copy_added_files;
        if !copy && visibility == Visibility::Private {
            let _ = reply.send(Response::err(
                ErrorCode::Invalid,
                "Turn on “Copy Added Files into Library” to add files to a private folder.",
            ));
            return;
        }
        let storage = self.paths.clone();
        let policy = self.probe_policy();
        self.pending_imports += 1;
        self.handle.spawn(async move {
            if copy {
                let staged = import::StagedUserImport::stage(storage, paths, policy).await;
                post(Event::ImportDone { staged, folder, visibility, reply });
            } else {
                let staged = import::StagedReferences::stage(storage, paths, policy).await;
                post(Event::ReferenceImportDone { staged, folder, reply });
            }
        });
    }

    fn finish_import(
        &mut self,
        staged: import::StagedUserImport,
        folder: Option<FolderId>,
        visibility: Visibility,
    ) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if self.is_staging() && visibility != Visibility::Public {
            return self.staging_forbidden().expect("staging");
        }
        if let Err((code, message)) = finish_import_destination(&self.library, self.unlocked, folder, visibility) {
            return Response::err(code, message);
        }
        let staged_ids: std::collections::HashSet<_> = staged.item_ids().collect();
        if self.library.items.iter().any(|item| staged_ids.contains(&item.id)) {
            return import::ImportError::Staging.response();
        }
        let dest = self.paths.dir_for(DirKind::Wallpapers, visibility);
        let thumbs = self.paths.dir_for(DirKind::Thumbs, visibility);
        let report = match staged.publish(&dest, &thumbs) {
            Ok(report) => report,
            Err(error) => return error.response(),
        };
        let added = report.imported.len();
        let items = report
            .imported
            .into_iter()
            .map(|imported| {
                let mut item = imported.item;
                item.folder = folder;
                item
            })
            .collect();
        let epoch = self.persistence_epoch();
        self.add_items(items);
        return self.persistence_reply_since(
            epoch,
            ok(&AddReport { added, skipped: report.skipped, results: &report.results }),
        );
    }

    fn add_items(&mut self, mut items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let av1: Vec<String> = if probe::av1_hardware() {
            Vec::new()
        } else {
            items.iter().filter(|item| item.codec.as_deref() == Some("av01")).map(|item| item.title.clone()).collect()
        };
        if !av1.is_empty() {
            crate::ui::av1_notice(&av1, self.settings.optimize_on_import);
        }
        let mut queue = Vec::new();
        for item in &mut items {
            item.volume = self.settings.volume;
            item.speed = self.settings.speed;
            if !self.is_staging() && !item.is_external() && item.needs_optimize && self.settings.optimize_on_import {
                queue.push(item.id);
            }
        }
        // Import producers have already validated the destination and assigned
        // it before inserting the item. Optimization never races with a move.
        self.library.items.extend(items);
        self.repair_playlist_assignments();
        let saved = self.persist_library_checked();
        self.reapply();
        self.restart_rotation();
        // Do not transform newly imported media until its row is durable.
        if saved {
            for item in queue {
                let _ = self.on_optimize_requested(item);
            }
        } else {
            self.defer_import_optimization(queue);
        }
    }

    fn finish_download_import(&mut self, job: &str, staged: import::StagedDownload) {
        if self.downloads.is_cancelled(job) || self.storage_guard().is_some() {
            self.downloads.complete(job, download::JobState::Cancelled);
            return;
        }
        if self.paths.media_root().is_some_and(|root| crate::storage::validate_root(root).is_err()) {
            self.downloads.complete(
                job,
                download::JobState::Failed { reason: "The folder with the wallpapers is not available.".into() },
            );
            return;
        }
        if staged.item_ids().any(|id| self.library.items.iter().any(|item| item.id == id)) {
            self.downloads
                .complete(job, download::JobState::Failed { reason: "Cannot save the downloaded wallpaper.".into() });
            return;
        }
        let Ok(items) = staged.publish(&self.paths.wallpapers_dir(), &self.paths.thumbs_dir()) else {
            self.downloads
                .complete(job, download::JobState::Failed { reason: "Cannot save the downloaded wallpaper.".into() });
            return;
        };
        let done =
            items.first().map(|item| download::JobState::Done { item: item.id.to_string(), path: item.path.clone() });
        let epoch = self.persistence_epoch();
        self.add_items(items);
        if self.persistence_epoch() != epoch {
            self.downloads.complete(job, download::JobState::Failed { reason: persistence::UNSAVED.into() });
            return;
        }
        if let Some(state) = done {
            self.downloads.complete(job, state);
        } else {
            self.downloads.complete(job, download::JobState::Failed { reason: "No wallpaper was saved.".into() });
        }
    }

    fn start_download(&mut self, url: String, consent: bool, reply: oneshot::Sender<Response>) {
        if let Some(error) = self.media_mutation_guard() {
            let _ = reply.send(error);
            return;
        }
        let queue = Arc::clone(&self.downloads);
        let paths = self.paths.clone();
        let settings_consent = self.settings.tools.install_consent;
        let policy = self.probe_policy();
        let height = self.max_display_px();
        let av1_hw = probe::av1_hardware();
        let pending = Arc::clone(&self.pending_downloads);
        let ticket = pending.begin();
        crate::ui::changed();
        self.reply_with(reply, async move {
            let resolved = download_spec(&url, consent || settings_consent, &paths, policy, height, av1_hw).await;
            let response = pending.finish(ticket, || match resolved {
                Ok(spec) => ok(&serde_json::json!({ "id": queue.enqueue(spec), "state": "queued" })),
                Err((code, message)) => Response::err(code, message),
            });
            crate::ui::changed();
            return response.unwrap_or_else(|| ok(&serde_json::json!({ "state": "cancelled" })));
        });
    }

    fn workshop_spec(&self, work: Work, title: String) -> steam::Spec {
        return steam::Spec {
            work,
            again: false,
            title,
            tools: self.paths.tools_dir(),
            incoming: self.paths.incoming_dir(),
            media_incoming: self.paths.media_incoming_dir(),
            folder: None,
            files: self.paths.engine_dir(),
            policy: self.probe_policy(),
        };
    }

    fn start_workshop_download(
        &mut self,
        item: &str,
        consent: bool,
        again: bool,
        folder: Option<&str>,
        reply: oneshot::Sender<Response>,
    ) {
        if let Some(error) = self.media_mutation_guard() {
            let _ = reply.send(error);
            return;
        }
        let Some(id) = workshop::link::identifier(item) else {
            let _ = reply.send(Response::err(ErrorCode::Invalid, "not a Workshop link or number"));
            return;
        };
        let folder = match folder.map(parse_folder).transpose() {
            Ok(folder) => folder,
            Err(response) => {
                let _ = reply.send(response);
                return;
            }
        };
        if let Err((code, message)) = workshop_destination(&self.library, folder) {
            let _ = reply.send(Response::err(code, message));
            return;
        }
        if !again && let Some(existing) = self.library.visible_workshop_item(id, self.unlocked) {
            let _ = reply.send(ok(&serde_json::json!({ "state": "done", "existing": true, "item": existing })));
            return;
        }
        let consent = consent || self.settings.tools.install_consent;
        let files = self.scene_files().is_none().then(|| self.workshop_spec(Work::Files, SCENE_FILES.to_string()));
        let mut spec = self.workshop_spec(Work::Item(id), String::new());
        spec.folder = folder;
        spec.again = again;
        let queue = Arc::clone(&self.workshop);
        let pending = Arc::clone(&self.pending_downloads);
        let ticket = pending.begin();
        crate::ui::changed();
        self.reply_with(reply, async move {
            let lookup = steam::details(&[id]).await;
            let prepared = lookup.map_err(|reason| Response::err(ErrorCode::Internal, reason)).and_then(|entries| {
                let entry =
                    entries.into_iter().next().ok_or_else(|| Response::err(ErrorCode::NotFound, NOT_SHOWABLE))?;
                may_download(&spec, consent)?;
                Ok(entry)
            });
            let response = pending.finish(ticket, || {
                let entry = match prepared {
                    Ok(entry) => entry,
                    Err(response) => return response,
                };
                spec.title = entry.title;
                let job = match queue.enqueue(spec) {
                    Ok(job) => job,
                    Err(reason) => return Response::err(ErrorCode::Busy, reason),
                };
                let drawn = matches!(entry.kind, proto::WorkshopKind::Scene | proto::WorkshopKind::Any);
                if let Some(files) = files.filter(|_| drawn) {
                    let _ = queue.enqueue(files);
                }
                ok(&serde_json::json!({ "id": job, "state": "queued" }))
            });
            crate::ui::changed();
            return response.unwrap_or_else(|| ok(&serde_json::json!({ "state": "cancelled" })));
        });
    }

    fn finish_workshop_import(&mut self, job: &str, staged: steam::StagedImport) {
        if self.storage_guard().is_some() {
            self.workshop.fail(job, persistence::RECOVERY_REQUIRED.into());
            return;
        }
        if self.paths.media_root().is_some_and(|root| crate::storage::validate_root(root).is_err()) {
            self.workshop.fail(job, "The folder with the wallpapers is not available.".into());
            return;
        }
        if self.workshop.is_cancelled(job) {
            self.workshop.finish_cancelled(job);
            return;
        }
        // Revalidate the exact originally selected folder. It may have been
        // deleted or made private while Steam was downloading. Never fall back
        // to an unfiled copy or expose media in a public directory on rejection.
        if let Err((_, reason)) = workshop_destination(&self.library, staged.folder()) {
            self.workshop.fail(job, reason.into());
            crate::ui::workshop_failed(reason);
            return;
        }
        if let Some(item) = staged.existing_item(&self.library, self.unlocked) {
            self.workshop.complete(job, Some(item.to_string()));
            return;
        }
        let items = staged
            .publish(&self.paths.wallpapers_dir(), &self.paths.thumbs_dir())
            .map_err(|error| format!("cannot save the wallpaper: {error}"));
        match items {
            Ok(items) => {
                let first = items.first().map(|item| item.id.to_string());
                // The freshly published items already carry their destination.
                let epoch = self.persistence_epoch();
                self.add_items(items);
                if self.persistence_epoch() == epoch {
                    self.workshop.complete(job, first);
                } else {
                    self.workshop.fail(job, persistence::UNSAVED.into());
                }
            }
            Err(reason) => {
                self.workshop.fail(job, reason.clone());
                crate::ui::workshop_failed(&reason);
            }
        }
    }

    fn start_scene_files(&mut self, consent: bool) -> Response {
        let spec = self.workshop_spec(Work::Files, SCENE_FILES.to_string());
        if let Err(response) = may_download(&spec, consent || self.settings.tools.install_consent) {
            return response;
        }
        let job = match self.workshop.enqueue(spec) {
            Ok(job) => job,
            Err(reason) => return Response::err(ErrorCode::Busy, reason),
        };
        crate::ui::changed();
        return ok(&serde_json::json!({ "id": job, "state": "queued" }));
    }

    pub fn choose_scene_files(&mut self, folder: &str) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if engine_root(std::path::Path::new(folder)).is_none() {
            return Response::err(ErrorCode::NotFound, NO_SCENE_FILES);
        }
        return self
            .dispatch(&Request::SettingsSet { patch: serde_json::json!({ "scenes": { "engine_folder": folder } }) });
    }

    pub fn fetch(
        &self,
        url: String,
        done: impl FnOnce(Option<Vec<u8>>) + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        if self.is_staging() {
            return self.handle.spawn(async move {
                done(None);
            });
        }
        return self.handle.spawn(async move {
            let bytes =
                crate::http::preview(&url).await.inspect_err(|error| tracing::info!(%error, "cannot load a preview"));
            done(bytes.ok());
        });
    }

    fn workshop_sign_out(&mut self) -> Response {
        let name = self.workshop.sign_out();
        self.settings.scenes.steam_account = None;
        self.persist_settings();
        return ok(&serde_json::json!({ "account": name }));
    }

    pub fn workshop_jobs(&self) -> Vec<steam::JobReport> {
        return self.workshop.reports();
    }

    // Publication is serialized on the App queue. The worker has only created
    // a verified private staged output, never touched the original path.
    fn commit_conversion(&mut self, staged: &transaction::Staged, optimized: bool) -> Result<String, Response> {
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        let id = staged.intent().item();
        if !staged.intent().authorized(&self.paths, &self.library, self.unlocked, self.unlock_epoch) {
            return Err(Response::err(
                ErrorCode::Invalid,
                "The wallpaper changed during the conversion. The original file was kept.",
            ));
        }
        let Some((control, owner)) = self.storage.conversion_owner() else {
            return Err(Response::err(ErrorCode::Internal, "The library is in use. Try again."));
        };
        // Flush any earlier legitimate debounced metadata edits before binding
        // the transaction to the exact old authoritative manifest.
        if self.persistence_status().library_dirty && !self.persist_library_checked() {
            return Err(Response::err(ErrorCode::Internal, persistence::UNSAVED));
        }
        let target = staged.destination().map_err(|_| {
            Response::err(ErrorCode::Media, "Cannot save the converted wallpaper. The original file was kept.")
        })?;
        let path = target
            .to_str()
            .ok_or_else(|| {
                Response::err(ErrorCode::Invalid, "Cannot save the converted wallpaper. The original file was kept.")
            })?
            .to_owned();
        let mut next = self.library.clone();
        let entry = next
            .items
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_ITEM))?;
        let probe = &staged.probe;
        entry.path.clone_from(&path);
        entry.media_revision = Some(staged.revision());
        entry.kind = probe.kind;
        entry.width = probe.width;
        entry.height = probe.height;
        entry.fps = probe.fps;
        entry.codec.clone_from(&probe.codec);
        entry.audio_codec.clone_from(&probe.audio_codec);
        entry.hdr = probe.hdr;
        entry.duration = probe.duration;
        entry.playable = true;
        entry.availability = crate::model::Availability::Available;
        entry.still_time = references::normalized_sample_time(entry.kind, entry.duration, entry.still_time);
        if optimized {
            entry.optimized = true;
            entry.needs_optimize = false;
            entry.optimize_reason = None;
        }
        references::normalize_assignment_samples(&mut next.placement, entry);
        playlists::repair_assignments(&mut next, self.unlocked);
        let published = match staged.publish(&control, owner, &self.library, &next) {
            Ok(published) => published,
            Err(error) => {
                tracing::warn!(%error.cause,"conversion publication refused");
                if error.recovery {
                    self.enter_persistence_recovery();
                    return Err(Response::err(ErrorCode::Internal, persistence::RECOVERY_REQUIRED));
                }
                return Err(Response::err(
                    ErrorCode::Media,
                    "Cannot save the converted wallpaper. The original file was kept.",
                ));
            }
        };
        if let Err(error) = self
            .commit_candidate_checked(&next, || published.verify(&control, &self.paths, &self.library, &next, owner))
        {
            if error.replaced || self.persistence.recovery_required() {
                return Err(Response::err(ErrorCode::Internal, persistence::RECOVERY_REQUIRED));
            }
            if transaction::recover(&control, &self.paths, &self.library, owner).is_err() {
                self.enter_persistence_recovery();
                return Err(Response::err(ErrorCode::Internal, persistence::RECOVERY_REQUIRED));
            }
            return Err(Response::err(
                ErrorCode::Internal,
                "Cannot save the converted wallpaper. The original file was kept.",
            ));
        }
        self.library = next;
        self.engine.forget(id);
        // Old bytes can be removed only when the verified next manifest is
        // authoritative. A failed cleanup retains the journal and freezes.
        if transaction::recover(&control, &self.paths, &self.library, owner).is_err() {
            self.enter_persistence_recovery();
            return Err(Response::err(ErrorCode::Internal, persistence::RECOVERY_REQUIRED));
        }
        self.reapply();
        self.restart_rotation();
        if let Some(snapshot) = self.library.items.iter().find(|entry| entry.id == id) {
            self.ensure_thumbnail(snapshot);
        }
        crate::ui::changed();
        Ok(path)
    }

    fn finish_optimize(&mut self, item: ItemId, result: Result<transaction::Staged, String>) {
        if self.optimize.is_cancelled(item) {
            self.optimize.publication_cancelled(item);
            self.optimize.reconcile(item);
            crate::ui::changed();
            return;
        }
        match result {
            Ok(staged) => match self.commit_conversion(&staged, true) {
                Ok(path) => self.optimize.publication_done(item, path),
                Err(response) => {
                    if let proto::ResponseBody::Err(error) = response.body {
                        self.optimize.publication_failed(item, &error.message);
                    }
                }
            },
            Err(reason) => {
                tracing::warn!(%item,%reason,"optimize failed; keeping original");
                self.optimize.publication_failed(item, &reason);
                // A failed conversion is not consent to remove an only original.
                if self.storage_guard().is_none() {
                    if let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == item) {
                        entry.optimize_reason = Some(reason);
                    }
                    self.persist_library();
                }
            }
        }
        self.optimize.reconcile(item);
        crate::ui::changed();
    }

    fn start_rotate(&mut self, id: &str, turns: u8, reply: oneshot::Sender<Response>) {
        if let Some(error) = self.media_mutation_guard() {
            let _ = reply.send(error);
            return;
        }
        let request = Request::Rotate { id: id.to_string(), turns };
        if let Some(denied) = self.deny(&request) {
            let _ = reply.send(denied);
            return;
        }
        let item = match parse_item(id) {
            Ok(item) => item,
            Err(response) => {
                let _ = reply.send(response);
                return;
            }
        };
        let Some(entry) = self.library.items.iter().find(|entry| entry.id == item) else {
            let _ = reply.send(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
            return;
        };
        if entry.is_external() {
            let _ = reply
                .send(Response::err(ErrorCode::Invalid, "Copy the file into LiveWall before rotating the wallpaper."));
            return;
        }
        let visibility = self.library.visibility(entry);
        let epoch = (visibility == Visibility::Private).then_some(self.unlock_epoch);
        let Ok(intent) = transaction::Intent::capture(&self.paths, entry, visibility, epoch) else {
            let _ = reply.send(Response::err(ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it."));
            return;
        };
        if !(1..=3).contains(&turns) {
            let _ = reply.send(Response::err(ErrorCode::Invalid, "turns must be 1, 2 or 3"));
            return;
        }
        if !entry.kind.turns() {
            let _ = reply.send(Response::err(ErrorCode::Media, crate::media::orient::NOT_TURNED));
            return;
        }
        if self.optimizing_item(item) || !self.rotating.insert(item) {
            let _ = reply.send(Response::err(ErrorCode::Busy, BEING_CONVERTED));
            return;
        }
        self.handle.spawn(async move {
            let task = tokio::task::spawn_blocking(move || crate::media::orient::stage_rotate(intent, turns));
            let result = task.await.unwrap_or_else(|_| Err("rotation failed".to_string()));
            post(Event::RotateDone { item, result, reply });
        });
    }

    fn finish_rotate(&mut self, item: ItemId, result: Result<transaction::Staged, String>) -> Response {
        let response = match result {
            Ok(staged) => match self.commit_conversion(&staged, false) {
                Ok(path) => ok(&serde_json::json!({"item":item,"path":path})),
                Err(error) => error,
            },
            Err(reason) => {
                tracing::warn!(%item,%reason,"rotate failed");
                Response::err(ErrorCode::Media, reason)
            }
        };
        self.rotating.remove(&item);
        crate::ui::changed();
        response
    }

    fn optimizing_item(&self, item: ItemId) -> bool {
        return self.optimize.busy(item);
    }

    pub fn is_rotating(&self, item: ItemId) -> bool {
        return self.rotating.contains(&item);
    }

    fn start_probe(&mut self, path: String, reply: oneshot::Sender<Response>) {
        let Some(kind) =
            std::path::Path::new(&path).extension().and_then(|value| value.to_str()).and_then(import::kind_for)
        else {
            let _ = reply.send(Response::err(ErrorCode::Media, "unsupported format"));
            return;
        };
        let policy = self.probe_policy();
        self.reply_with(reply, async move {
            let task = tokio::task::spawn_blocking(move || {
                let found = probe::inspect(std::path::Path::new(&path), kind);
                let verdict = probe::verdict(&found, policy);
                return (found, verdict);
            });
            return match task.await {
                Ok((found, verdict)) => ok(&serde_json::json!({ "probe": found, "verdict": verdict })),
                Err(_) => Response::err(ErrorCode::Internal, "probe failed"),
            };
        });
    }

    fn start_tools(&mut self, reply: oneshot::Sender<Response>) {
        let tools_dir = self.paths.tools_dir();
        self.reply_with(reply, async move {
            let report = tools::report(&tools_dir).await;
            return ok(&report);
        });
    }

    fn start_tools_install(&mut self, tool: &str, consent: bool, reply: oneshot::Sender<Response>) {
        let Some(kind) = tools::ToolKind::from_id(tool) else {
            let _ = reply.send(Response::err(ErrorCode::Invalid, "unknown tool"));
            return;
        };
        if !consent && !self.settings.tools.install_consent {
            let _ = reply.send(Response::err(ErrorCode::ConsentRequired, "tool installation requires consent"));
            return;
        }
        let tools_dir = self.paths.tools_dir();
        self.pending_tool_installs += 1;
        self.handle.spawn(async move {
            let response = match tools::install(kind, &tools_dir).await {
                Ok(path) => ok(&serde_json::json!({ "tool": kind, "path": path.to_string_lossy() })),
                Err(message) => Response::err(ErrorCode::ToolMissing, message),
            };
            post(Event::ToolsInstallDone { response, reply });
        });
    }

    fn on_optimize_requested(&self, item: ItemId) -> Result<(), (ErrorCode, String)> {
        if self.is_staging() {
            return Err((ErrorCode::Invalid, "This operation is unavailable in isolated update staging.".into()));
        }
        if let Some(error) = self.media_mutation_guard()
            && let proto::ResponseBody::Err(error) = error.body
        {
            return Err((error.code, error.message));
        }
        let Some(entry) = self.library.items.iter().find(|entry| entry.id == item) else {
            return Err((ErrorCode::NotFound, NO_SUCH_ITEM.to_string()));
        };
        if entry.is_external() {
            return Err((ErrorCode::Invalid, "Copy the file into LiveWall before optimizing the wallpaper.".into()));
        }
        let visibility = self.library.visibility(entry);
        if visibility == Visibility::Private && !self.unlocked {
            return Err((ErrorCode::Locked, LOCKED.into()));
        }
        let epoch = (visibility == Visibility::Private).then_some(self.unlock_epoch);
        let intent = transaction::Intent::capture(&self.paths, entry, visibility, epoch)
            .map_err(|_| (ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it.".into()))?;
        let input = intent.source().to_path_buf();

        if !entry.needs_optimize {
            return Err((ErrorCode::Media, "This wallpaper does not need optimizing.".to_string()));
        }
        if self.rotating.contains(&item) {
            return Err((ErrorCode::Busy, BEING_CONVERTED.to_string()));
        }
        let tools_dir = self.paths.tools_dir();
        let container =
            std::path::Path::new(&entry.path).extension().and_then(|value| value.to_str()).map(str::to_ascii_lowercase);
        let route = if entry.kind == ItemKind::Gif {
            plan::Route::Apple
        } else {
            plan::route(container.as_deref(), entry.codec.as_deref(), probe::av1_hardware())
        };
        let ffmpeg = match route {
            plan::Route::Apple => None,
            plan::Route::Ffmpeg => match tools::locate(tools::ToolKind::Ffmpeg, &tools_dir) {
                Some(path) => Some(path),
                None => return Err((ErrorCode::ToolMissing, tools::FFMPEG_MISSING.to_string())),
            },
        };
        let fallback = plan::Source {
            width: entry.width,
            height: entry.height,
            fps: entry.fps,
            bit_depth: None,
            hdr: entry.hdr,
            transfer: None,
            audio: plan::audio_plan(entry.audio_codec.as_deref(), false),
        };
        let job = optimize::Job {
            item,
            kind: entry.kind,
            input,
            intent,
            ffmpeg,
            fps_limit: self.settings.optimize_fps_limit,
            max_pixels: self.max_display_px(),
            duration: entry.duration,
            fallback,
        };
        if !self.optimize.enqueue(job) {
            return Err((ErrorCode::Busy, "This wallpaper is already being optimized.".to_string()));
        }
        return Ok(());
    }

    fn start_optimize(&self, id: &str) -> Result<Response, Response> {
        let uuid = parse_item(id)?;
        return Ok(match self.on_optimize_requested(uuid) {
            Ok(()) => ok(&serde_json::json!({ "id": id, "state": "queued" })),
            Err((code, message)) => Response::err(code, message),
        });
    }

    fn optimize_status(&self, id: &str) -> Result<Response, Response> {
        let uuid = parse_item(id)?;
        if !self.unlocked && self.library.is_private_id(uuid) {
            return Ok(Response::err(ErrorCode::NotFound, NO_OPTIMIZE_JOB));
        }
        return Ok(match self.optimize.status(uuid) {
            Some(optimize::JobState::Done { .. }) if self.optimize.busy(uuid) => {
                ok(&optimize::JobState::Running { percent: 1.0, speed: None }.report(uuid))
            }
            Some(state) => ok(&state.report(uuid)),
            None => Response::err(ErrorCode::NotFound, NO_OPTIMIZE_JOB),
        });
    }

    fn download_status(&self, id: &str) -> Response {
        if let Some(report) = self.workshop.status(id) {
            return ok(&report);
        }
        return match self.downloads.status(id) {
            Some(state) => ok(&state.report(id)),
            None => Response::err(ErrorCode::NotFound, "no such download job"),
        };
    }

    fn download_reports(&self) -> Response {
        let jobs = self.downloads.reports().into_iter().map(serde_json::to_value);
        let jobs = jobs.chain(self.workshop.reports().into_iter().map(serde_json::to_value));
        return ok(&jobs.flatten().collect::<Vec<Value>>());
    }

    fn probe_policy(&self) -> probe::Policy {
        return probe::Policy { fps_limit: self.settings.optimize_fps_limit, max_pixels: self.max_display_px() };
    }

    fn max_display_px(&self) -> u32 {
        return self.engine.max_display_px();
    }

    pub fn run_hotkey(&mut self, action: HotkeyAction) {
        if self.is_staging() && action != HotkeyAction::Lock {
            return;
        }
        if self.mutation_busy() && action != HotkeyAction::Lock {
            return;
        }
        match action {
            HotkeyAction::Next => {
                let _ = self.select(Selection::Next, None);
            }
            HotkeyAction::Previous => {
                let _ = self.select(Selection::Previous, None);
            }
            HotkeyAction::Random => {
                let _ = self.select(Selection::Random, None);
            }
            HotkeyAction::TogglePause => {
                let paused = self.paused;
                let _ = self.set_paused(!paused);
            }
            HotkeyAction::ToggleMute => {
                let muted = self.settings.muted;
                let _ = self.set_muted(!muted);
            }
            HotkeyAction::VolumeUp => self.nudge_volume(VOLUME_STEP),
            HotkeyAction::VolumeDown => self.nudge_volume(-VOLUME_STEP),
            HotkeyAction::Lock => self.lock(),
        }
    }

    fn nudge_volume(&mut self, delta: f32) {
        let Some(id) = self.primary_visible_item() else { return };
        let Some(entry) = self.library.items.iter().find(|entry| entry.id == id) else { return };
        let base = if entry.muted { 0.0 } else { entry.volume };
        let volume = (base + delta).clamp(0.0, 1.0);
        let _ = self.set_item(&id.to_string(), Some(volume), None, Some(volume <= 0.0), None);
    }

    fn showing_item(&self) -> Option<ItemId> {
        self.engine.primary_live_desired(&self.library, self.reveals_desktop(), self.unlocked)
    }

    fn current_title(&self) -> Option<String> {
        if self.playback_redacted() {
            return Some(i18n::tr("Private wallpaper"));
        }
        let id = self.showing_item()?;
        privacy::title_for_item(&self.library, id, self.unlocked).map(|title| match title {
            privacy::Title::Name(name) => name,
            privacy::Title::Private => i18n::tr("Private wallpaper"),
        })
    }

    fn run_menu(&mut self, action: MenuAction) {
        if self.is_staging()
            && !matches!(
                action,
                MenuAction::OpenLibrary | MenuAction::OpenSettings | MenuAction::Quit | MenuAction::ToggleMute
            )
        {
            return;
        }
        if self.mutation_busy()
            && !matches!(action, MenuAction::OpenLibrary | MenuAction::OpenSettings | MenuAction::Quit)
        {
            return;
        }
        match action {
            MenuAction::TogglePause => {
                let paused = self.paused;
                let _ = self.set_paused(!paused);
            }
            MenuAction::Next => {
                let _ = self.select(Selection::Next, None);
            }
            MenuAction::Previous => {
                let _ = self.select(Selection::Previous, None);
            }
            MenuAction::Random => {
                let _ = self.select(Selection::Random, None);
            }
            MenuAction::ToggleMute => {
                let muted = self.settings.muted;
                let _ = self.set_muted(!muted);
            }
            MenuAction::ToggleLaunchAtLogin => {
                let enabled = !self.settings.launch_at_login;
                let _ = self.set_login_item(enabled);
            }
            MenuAction::OpenLibrary => crate::ui::reopen(),
            MenuAction::OpenSettings => crate::ui::open_settings(),
            MenuAction::Quit => self.shutdown(),
        }
    }

    fn shutdown(&mut self) {
        self.wind_down();
        NSApplication::sharedApplication(self.mtm).terminate(None);
    }

    pub fn wind_down(&mut self) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        self.storage.cancel_on_shutdown();
        self.stop_reference_checks();
        let pending_save = self.save_timer.take();
        if !self.mutation_busy() {
            let status = self.persistence_status();
            if pending_save.is_some() || status.library_dirty {
                self.persist_library();
            }
            if status.settings_dirty {
                self.persist_settings();
            }
        }
        cancel_timer(pending_save);
        self.rotation.stop();
        for id in self.hotkeys.registered_playlists() {
            self.hotkeys.unregister_playlist(id);
        }
        self.engine.stop();
        // Also when the app ends for an update: the desktop pictures come back before the new version takes over.
        let ordinary_effects = !self.is_staging();
        // Never address swap-state through an externally replaced control root.
        if ordinary_effects && self.storage.verify_owner(self.paths.control_dir()).is_ok() {
            // After a move of the library nobody has looked at the displays any more.
            let mut facts = self.display_inventory_facts();
            (facts.storage_or_recovery, facts.stopped) = (false, false);
            self.display_inventory.refresh(facts.action(), false, self.mtm);
            self.engine.restore_desktop();
        }
        // No live windows remain. Ordinary verified restore has finished or
        // retained uncertain leases. Permanently hide the shared observer.
        self.hide_display_inventory();
        if ordinary_effects {
            process::kill_all();
        }
        crate::ui::dismiss_sheets();
    }

    fn sync_menu(&self) {
        let recovery = self.persistence.privacy_recovery_required();
        self.menu.update(
            &MenuState {
                title: if recovery { None } else { self.current_title() },
                paused: self.paused,
                status: if recovery {
                    Some(self.strings.get(persistence::PRIVACY_RECOVERY_REQUIRED))
                } else {
                    self.update_install_warning()
                        .map(|reason| self.strings.get(reason))
                        .or_else(|| self.pause_reason().map(|reason| reason.text(&self.strings)))
                },
                muted: self.settings.muted,
                launch_at_login: self.settings.launch_at_login,
            },
            &self.strings,
        );
        self.menu.update_popover(|| self.status_popover_state(false));
    }

    fn popover_binding(&self, target: &ApplyTarget) -> Option<crate::ui::status_popover::Binding> {
        use crate::ui::status_popover::Binding;
        let raw = match target {
            ApplyTarget::Default => self.library.placement.default.playlist,
            ApplyTarget::Space { space } => {
                self.validate_primary_target(target, false).ok()?;
                self.library.placement.spaces.get(space).and_then(|assignment| assignment.playlist)
            }
        };
        Some(raw.map_or(Binding::Unbound, |id| {
            if self.library.playlist(id).is_some() && (self.unlocked || !self.library.playlist_private(id)) {
                Binding::Visible(id)
            } else {
                Binding::Sealed
            }
        }))
    }

    fn popover_inherits_list(&self, target: &ApplyTarget) -> bool {
        match target {
            ApplyTarget::Default => false,
            ApplyTarget::Space { space } => {
                self.library.placement.default.playlist.is_some()
                    && self
                        .library
                        .placement
                        .spaces
                        .get(space)
                        .is_none_or(|assignment| assignment.item.is_none() && assignment.playlist.is_none())
            }
        }
    }

    fn popover_changed() -> Response {
        Response::err(ErrorCode::Invalid, "The wallpaper or playlist changed. Choose again.")
    }

    fn popover_ticket_target(&mut self, ticket: &crate::ui::ScopeTicket) -> Option<ApplyTarget> {
        // A popover's explicit Default preserves existing overrides, unlike
        // the library-wide Everywhere action. Recheck the same physical
        // primary and fresh accepted observation before inspecting a list.
        let (target, _) = self.validate_scope_ticket(ticket)?;
        self.validate_primary_target(&target, false).ok()?;
        Some(target)
    }

    pub(crate) fn popover_assign(&mut self, choice: &crate::ui::status_popover::AssignChoice) -> Response {
        use crate::ui::status_popover::Binding;
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let Some(target) = self.popover_ticket_target(&choice.ticket) else { return Self::popover_changed() };
        if choice.previous == Binding::Sealed || self.popover_binding(&target) != Some(choice.previous) {
            return Self::popover_changed();
        }
        match choice.playlist {
            Some(id) => {
                let Some(list) = self.library.playlist(id) else { return Self::popover_changed() };
                if choice.revision != Some(list.revision) || (!self.unlocked && self.library.playlist_private(id)) {
                    return Self::popover_changed();
                }
            }
            None if choice.revision.is_some() => return Self::popover_changed(),
            None => {}
        }
        self.dispatch(&Request::PlaylistAssign {
            playlist: choice.playlist.map(|id| id.to_string()),
            target,
            everywhere: false,
        })
    }

    pub(crate) fn popover_shuffle(
        &mut self,
        choice: crate::ui::status_popover::ShuffleChoice,
        desired: bool,
    ) -> Response {
        use crate::ui::status_popover::{Binding, ShuffleChoice};
        if let Some(error) = self.storage_guard() {
            return error;
        }
        match choice {
            ShuffleChoice::Legacy { ticket, previous } => {
                let Some(target) = self.popover_ticket_target(&ticket) else { return Self::popover_changed() };
                if self.popover_binding(&target) != Some(Binding::Unbound)
                    || self.popover_inherits_list(&target)
                    || self.settings.shuffle != previous
                {
                    return Self::popover_changed();
                }
                self.dispatch(&Request::SettingsSet { patch: serde_json::json!({"shuffle":desired}) })
            }
            ShuffleChoice::Timer { ticket, id, revision, previous } => {
                let Some(target) = self.popover_ticket_target(&ticket) else { return Self::popover_changed() };
                if self.popover_binding(&target) != Some(Binding::Visible(id)) {
                    return Self::popover_changed();
                }
                let Some(list) = self.library.playlist(id) else { return Self::popover_changed() };
                if list.revision != revision
                    || list.shuffle != previous
                    || !matches!(list.schedule, crate::model::PlaylistSchedule::Timer)
                {
                    return Self::popover_changed();
                }
                self.dispatch(&Request::PlaylistUpdate {
                    id: id.to_string(),
                    name: None,
                    items: None,
                    interval_minutes: None,
                    shuffle: Some(desired),
                    auto_rotate: None,
                    schedule: None,
                    wait_video_end: None,
                    change_while_paused: None,
                    start_first: None,
                    transition: None,
                    clear_transition: false,
                    hotkey: None,
                    clear_hotkey: false,
                    expected_revision: Some(revision),
                })
            }
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn popover_item_volume(&mut self, id: ItemId, percent: f64) -> Response {
        if !percent.is_finite()
            || self.primary_visible_item() != Some(id)
            || !self.source_path_available(id)
            || !self.library.items.iter().any(|item| {
                item.id == id
                    && item.is_playable()
                    && item.has_sound()
                    && (self.unlocked || !self.library.is_private(item))
            })
        {
            return Self::popover_changed();
        }
        let volume = (percent.clamp(0.0, 100.0) / 100.0) as f32;
        self.dispatch(&Request::SetItem {
            item: id.to_string(),
            volume: Some(volume),
            speed: None,
            muted: Some(volume <= 0.0),
            still_time: None,
        })
    }

    pub(crate) fn popover_private_lock(&mut self, expected_unlocked: bool) -> Response {
        if self.unlocked != expected_unlocked || !self.library.folders.iter().any(|folder| folder.locked) {
            return Self::popover_changed();
        }
        if expected_unlocked {
            self.lock();
        } else {
            if let Some(error) = self.storage_guard() {
                return error;
            }
            self.request_unlock();
        }
        ok(&serde_json::json!({"unlocked":self.unlocked}))
    }

    // Called only on popover open or while it is visible; no hidden artwork read,
    // no new polling, and never request an image for a private item.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn status_popover_state(&self, request_missing: bool) -> crate::ui::status_popover::State {
        use crate::ui::status_popover::{
            Binding, Destination, ItemVolume, PlaylistChoice, SaveWarning, State, Thumbnail, public_art,
            visible_playlist_name,
        };
        let durable = self.persistence_status();
        if durable.recovery_required {
            return State::recovery(
                self.strings.get("Recovery required"),
                self.strings.get(durable.error.unwrap_or(persistence::RECOVERY_REQUIRED)),
            );
        }
        let protected = self.primary_playback_protected();
        let target = if protected { None } else { self.current_target() };
        let (spaces, current_space) = self.desktops();
        let valid_active =
            target.as_ref().is_some_and(|target| primary_target_admission(target, false, &spaces).is_ok());
        let private: std::collections::HashSet<_> =
            self.library.items.iter().filter(|item| self.library.is_private(item)).map(|item| item.id).collect();
        let eligible: std::collections::HashSet<_> = self
            .library
            .items
            .iter()
            .filter(|item| item.is_playable() && (self.unlocked || !private.contains(&item.id)))
            .map(|item| item.id)
            .collect();
        let choices: Vec<_> =
            self.library
                .playlists
                .iter()
                .filter_map(|list| {
                    visible_playlist_name(self.unlocked, list.items.iter().any(|id| private.contains(id)), &list.name)
                        .map(|title| PlaylistChoice {
                            id: list.id,
                            title,
                            revision: list.revision,
                            eligible: list.items.iter().any(|id| eligible.contains(id)),
                            timer: matches!(list.schedule, crate::model::PlaylistSchedule::Timer),
                            shuffle: list.shuffle,
                        })
                })
                .collect();
        let project_binding = |raw: Option<crate::model::PlaylistId>| {
            raw.map_or(Binding::Unbound, |id| {
                if choices.iter().any(|list| list.id == id) { Binding::Visible(id) } else { Binding::Sealed }
            })
        };
        let binding = target.as_ref().and_then(|target| match target {
            ApplyTarget::Default => self.library.placement.default.playlist,
            ApplyTarget::Space { space } => {
                self.library.placement.spaces.get(space).and_then(|assignment| assignment.playlist)
            }
        });
        let default_binding = project_binding(self.library.placement.default.playlist);
        let mut destinations = Vec::new();
        let primary = self.primary_scope_ticket();
        if let Some(ticket) =
            crate::ui::ScopeTicket::capture_target_bound(&ApplyTarget::Default, &spaces, primary.as_ref())
        {
            destinations.push(Destination {
                target: ApplyTarget::Default,
                ticket,
                label: self.strings.get("Default Wallpaper"),
                binding: default_binding,
                inherits_playlist: false,
            });
        }
        let unique = unique_primary_spaces(&spaces);
        for (index, space) in spaces.iter().enumerate().filter(|(_, space)| unique.contains(space.as_str())) {
            let dest = ApplyTarget::Space { space: space.clone() };
            if self.validate_primary_target(&dest, false).is_err() {
                continue;
            }
            let Some(ticket) = crate::ui::ScopeTicket::capture_target_bound(&dest, &spaces, primary.as_ref()) else {
                continue;
            };
            let raw = self.library.placement.spaces.get(space).and_then(|assignment| assignment.playlist);
            let label = self.strings.format("Desktop %ld", &[i18n::Arg::Int(i64::try_from(index).unwrap_or(0) + 1)]);
            destinations.push(Destination {
                inherits_playlist: self.popover_inherits_list(&dest),
                target: dest,
                ticket,
                label,
                binding: project_binding(raw),
            });
        }
        let destination = if protected {
            self.strings.get("Private wallpaper")
        } else if self.primary_direct_assignment() {
            self.strings.get("Wallpaper of this display")
        } else {
            match target.as_ref().filter(|_| valid_active) {
                Some(ApplyTarget::Default) => self.strings.get("Default Wallpaper"),
                Some(ApplyTarget::Space { .. }) => {
                    self.strings.format("Desktop %ld", &[i18n::Arg::Int(i64::try_from(current_space).unwrap_or(0) + 1)])
                }
                None => self.strings.get("macOS does not name this desktop now. Choose Default Wallpaper."),
            }
        };
        let active = if protected {
            Binding::Sealed
        } else if valid_active {
            project_binding(binding)
        } else {
            Binding::Unbound
        };
        let playlist = match active {
            Binding::Visible(id) => choices.iter().find(|list| list.id == id).map(|list| list.title.clone()),
            _ => None,
        };
        let busy = self.mutation_busy();
        let transport = !busy
            && valid_active
            && !protected
            && match active {
                Binding::Sealed => false,
                Binding::Unbound => !eligible.is_empty(),
                Binding::Visible(id) => choices.iter().find(|list| list.id == id).is_some_and(|list| list.eligible),
            };
        let current = self.primary_visible_item().and_then(|id| self.library.items.iter().find(|item| item.id == id));
        let status = if protected {
            None
        } else if self.paused {
            Some(self.strings.get("Paused by you"))
        } else {
            self.wallpaper_status().map(|status| {
                status.reason.map_or_else(
                    || {
                        self.strings.get(match status.state {
                            PlayState::Still => "This desktop shows a still image",
                            PlayState::Playing => "Playing",
                            PlayState::Paused | PlayState::Unloaded => "Paused",
                        })
                    },
                    |reason| reason.text(&self.strings),
                )
            })
        };
        let valid_source = current.is_some_and(|item| self.source_path_available(item.id));
        let thumbnail = current.and_then(|item| {
            public_art(private.contains(&item.id), || {
                if !valid_source {
                    return None;
                }
                let directory = self.paths.owned_cache_dir(DirKind::Thumbs, Visibility::Public).ok()?;
                let path = thumb::item_file(&directory, item);
                let image = Thumbnail::existing(path);
                if request_missing && image.is_none() {
                    self.ensure_thumbnail(item);
                }
                image
            })
        });
        let item_volume =
            current.filter(|item| !protected && item.has_sound() && item.is_playable() && valid_source).map(|item| {
                ItemVolume { id: item.id, percent: if item.muted { 0.0 } else { f64::from(item.volume) * 100.0 } }
            });
        let saving = durable.error.map(|error| SaveWarning {
            text: self.strings.get(error),
            retry: (durable.library_dirty || durable.settings_dirty) && !busy,
        });
        State {
            title: self.current_title(),
            status,
            destination,
            playlist,
            paused: self.paused,
            muted: self.settings.muted,
            volume_percent: f64::from(self.settings.volume) * 100.0,
            item_volume,
            active_target: target,
            destinations,
            playlists: choices,
            legacy_shuffle: self.settings.shuffle,
            private_unlocked: self.library.folders.iter().any(|folder| folder.locked).then_some(self.unlocked),
            busy,
            saving,
            transport,
            pause_allowed: transport || self.primary_typed_pause_allowed(),
            thumbnail,
        }
    }

    fn playback(&self) -> Playback {
        return Playback {
            paused: self.paused,
            muted: self.settings.muted,
            stop_after: self.settings.stop_after_seconds,
            verdict: self.verdict.clone(),
            reveal: self.reveals_desktop(),
            unlocked: self.unlocked,
            silenced: self.previewing,
            scenes: Manner { fps: self.settings.scene_fps(self.limited_power), listen: self.settings.scenes.listen },
            gif_fps_limit: self.settings.adaptive_cap(self.limited_power),
        };
    }

    pub fn reveals_desktop(&self) -> bool {
        return privacy::reveals_desktop(self.unlocked, &self.settings.privacy);
    }

    pub fn set_previewing(&mut self, item: Option<ItemId>) {
        if self.is_staging() {
            return;
        }
        if self.storage_busy() {
            return;
        }
        if self.previewing == item {
            return;
        }
        self.previewing = item;
        let playback = self.playback();
        self.engine.refresh_playback(&self.library, &playback);
        self.publish_status();
    }

    fn detect(&self) -> rules::Snapshot {
        if self.is_staging() {
            return rules::Snapshot::default();
        }
        let to_rect = |value: objc2_core_foundation::CGRect| {
            return rules::Rect::new(value.origin.x, value.origin.y, value.size.width, value.size.height);
        };
        let frame = to_rect(self.engine.display().frame);
        let usable = to_rect(self.engine.usable_frame());
        let signals = detect::Signals {
            display_asleep: self.display_asleep,
            screen_locked: self.screen_locked,
            screensaver: self.screensaver,
            occluded: self.engine.occluded(),
            thermal_hot: self.thermal_hot,
            low_power: self.low_power,
        };
        return detect::snapshot(frame, usable, signals);
    }

    fn refresh_rules(&mut self) {
        if self.is_staging() || self.storage_busy() {
            return;
        }
        self.snapshot = self.detect();
        let config = rules::Config::from_settings(&self.settings);
        let was_running = self.verdict.action.keeps_running();
        self.verdict = rules::evaluate(&self.snapshot, &config);
        if was_running != self.verdict.action.keeps_running() {
            self.restart_rotation();
        }
        let playback = self.playback();
        self.engine.refresh_playback(&self.library, &playback);
        self.refresh_power();
        self.publish_status();
    }

    fn refresh_power(&mut self) {
        if self.is_staging() || self.storage_busy() {
            self.nap.end();
            cancel_timer(self.geometry_timer.take());
            return;
        }
        if self.engine.any_playing() {
            self.nap.begin();
        } else {
            self.nap.end();
        }
        self.update_geometry_timer();
    }

    fn update_geometry_timer(&mut self) {
        let needed = rules::geometry_poll_needed(self.engine.any_playing(), &self.verdict, &self.settings);
        match (needed, self.geometry_timer.is_some()) {
            (true, false) => self.start_geometry_timer(),
            (false, true) => cancel_timer(self.geometry_timer.take()),
            _ => {}
        }
    }

    fn start_geometry_timer(&mut self) {
        self.geometry_timer = Some(schedule_timer(GEOMETRY_POLL_SECONDS, true, || Event::GeometryTick));
    }

    fn sync(&mut self, force_desktop: bool) {
        if self.storage_busy() {
            return;
        }
        let playback = self.playback();
        self.engine.sync(&self.library, &playback);
        self.engine.refresh_desktop(&self.library, force_desktop);
        self.restart_rotation();
        self.refresh_active_references();
        self.publish_live_projection();
        crate::ui::changed();
    }

    fn reapply(&mut self) {
        self.reapply_with(None);
    }

    fn reapply_with(&mut self, request: Option<&proto::Transition>) {
        if self.storage_busy() {
            return;
        }
        let playback = self.playback();
        let transition = crate::engine::transition::resolve(&self.settings.transition, request);
        self.engine.reapply(&self.library, &playback, Some(&transition));
        self.engine.refresh_desktop(&self.library, false);
        self.refresh_active_references();
        self.refresh_power();
        self.publish_status();
        self.publish_live_projection();
    }

    fn persist_library(&self) {
        self.persist_library_checked();
    }

    fn refresh_wallpaper_tint(&mut self) {
        self.engine.set_tint(crate::ui::palette::Look::wallpaper_tint(&self.settings.appearance));
    }

    fn persist_settings(&self) {
        self.persist_settings_checked();
    }

    pub fn library(&self) -> &Library {
        return &self.library;
    }

    pub fn settings(&self) -> &Settings {
        return &self.settings;
    }

    pub fn paths(&self) -> &Paths {
        return &self.paths;
    }

    fn display_inventory_facts(&self) -> display_inventory::InventoryFacts {
        display_inventory::InventoryFacts {
            staging: self.is_staging(),
            storage_or_recovery: self.storage_busy(),
            stopped: self.stopped,
            display_asleep: self.display_asleep,
            screen_locked: self.screen_locked,
            screensaver: self.screensaver,
        }
    }

    /// After an event of the system. Everything in between works with this reading.
    fn refresh_display_inventory(&mut self, session_lost: bool) {
        self.display_retry.restart();
        self.read_displays(session_lost);
    }

    fn read_displays(&mut self, session_lost: bool) {
        if self.display_inventory.refresh(self.display_inventory_facts().action(), session_lost, self.mtm) {
            crate::ui::changed();
        }
        self.display_retry.arm(self.display_inventory.wanting());
    }

    /// Reads the displays again right before a choice for one of their desktops is carried out. Tells whether they are
    /// still the ones the choice was made for.
    fn displays_unchanged(&mut self) -> bool {
        let seen = self.display_inventory().map(|capture| capture.revision);
        let now = self.display_inventory.capture_current(self.mtm).map(|capture| capture.revision);
        let same = seen.is_some() && seen == now;
        if !same {
            self.sync(false);
        }
        same
    }

    fn hide_display_inventory(&self) {
        if self.display_inventory.hide() {
            crate::ui::changed();
        }
    }

    pub(crate) fn display_inventory(&self) -> Option<crate::platform::multi_display::Capture> {
        self.display_inventory.current()
    }

    /// What every display shows. Nothing while the windows still follow an older reading.
    pub(crate) fn display_live_projection(&self) -> DisplayLiveProjection {
        let capture = self.display_inventory();
        let current = capture.as_ref().filter(|capture| self.engine.live_render_revision() == Some(capture.revision));
        let live = current.map(|capture| {
            let reports = self.engine.live_display_reports(&self.library).into_iter();
            let public = reports.map(|report| PublicLiveTargetStatus {
                display: report.scope.display_key().as_str().to_owned(),
                space: report.scope.raw_space().map(str::to_owned),
                primary: report.scope.primary,
                state: if report.scope.protected(&self.library, self.unlocked) {
                    crate::engine::LiveTargetState::Protected
                } else {
                    report.state
                },
                revision: capture.revision,
            });
            public.collect()
        });
        DisplayLiveProjection { capture, live }
    }

    fn publish_live_projection(&mut self) {
        let live = self.display_live_projection().live;
        if live != self.shown_live_status {
            self.shown_live_status = live;
            crate::ui::changed();
        }
    }

    pub(crate) fn primary_scope_available(&self) -> bool {
        self.engine.primary_live_scope().is_some()
    }

    /// Which display is the primary one, and in which reading. A menu that was opened before a change cannot choose for
    /// another display.
    pub(crate) fn primary_scope_ticket(&self) -> Option<crate::ui::PrimaryScopeTicket> {
        let capture = self.display_inventory()?;
        let display = capture.primary()?.physical_uuid.as_str().to_owned();
        Some(crate::ui::PrimaryScopeTicket { display, observation: capture.revision })
    }

    pub(crate) fn validate_scope_ticket(&mut self, ticket: &crate::ui::ScopeTicket) -> Option<(ApplyTarget, bool)> {
        if self.storage_guard().is_some() || self.stopped {
            return None;
        }
        if matches!(ticket, crate::ui::ScopeTicket::Space { .. }) && !self.displays_unchanged() {
            return None;
        }
        let known = self.desktops().0;
        let primary = self.primary_scope_ticket();
        let (target, everywhere) = ticket.destination_bound(&known, primary.as_ref())?;
        self.validate_primary_target(&target, everywhere).ok()?;
        Some((target, everywhere))
    }

    /// Where the wallpapers of all desktops are set, those that nobody looks at now included.
    fn active_live_targets(&self) -> Vec<ApplyTarget> {
        active_legacy_targets(&self.library, self.engine.live_scopes())
    }

    /// Where the wallpapers on the screen now are set.
    fn visible_live_targets(&self) -> Vec<ApplyTarget> {
        active_legacy_targets(&self.library, self.engine.front_live_scopes())
    }

    /// Whether a sealed library must keep quiet about what is on the screen, even if it is a public substitute.
    fn playback_redacted(&self) -> bool {
        !self.unlocked
            && (self.engine.has_protected_live_material(&self.library)
                || self.engine.front_live_scopes().any(|scope| scope.protected(&self.library, self.unlocked)))
    }

    /// The desktops of the primary display in the order of Mission Control, and which of them is in front.
    pub fn desktops(&self) -> (Vec<String>, usize) {
        let (spaces, front) = if self.is_staging() {
            let topology = self.engine.spaces();
            (spaces::plan(topology), Some(topology.current.clone()))
        } else {
            let Some(capture) = self.display_inventory() else { return (Vec::new(), 0) };
            let spaces =
                capture.primary().map(|display| display.desktops().map(|space| space.raw_uuid.clone()).collect());
            let front = self.engine.primary_live_scope().and_then(|scope| scope.raw_space());
            (spaces.unwrap_or_default(), front.map(str::to_owned))
        };
        let current = spaces.iter().position(|space| front.as_ref() == Some(space)).unwrap_or(spaces.len());
        (spaces, current)
    }
    pub(crate) fn desktop_identity_warning(&self) -> Option<&'static str> {
        self.engine.desktop_identity_warning()
    }

    /// Whether the Lock Screen keeps a macOS wallpaper because it could not be brought back.
    pub(crate) fn keeps_macos_wallpaper(&self) -> bool {
        self.engine.leaves_desktop_alone()
    }

    pub(crate) fn replace_macos_wallpaper(&mut self) {
        if !self.is_staging() && !self.storage_busy() {
            self.engine.replace_nameless(&self.library);
            crate::ui::changed();
        }
    }

    fn validate_primary_target(&self, target: &ApplyTarget, everywhere: bool) -> Result<(), Response> {
        primary_target_admission(target, everywhere, &self.desktops().0)
            .map_err(|(code, message)| Response::err(code, message))?;
        if let ApplyTarget::Space { space } = target
            && !self.is_staging()
            && self.library.legacy_scope_ambiguous(space)
        {
            return Err(Response::err(ErrorCode::NotFound, "No such desktop."));
        }
        Ok(())
    }

    pub fn optimize_progress(&self, item: ItemId) -> Option<f64> {
        return match self.optimize.status(item)? {
            optimize::JobState::Queued => Some(0.0),
            optimize::JobState::Running { percent, .. } => Some(percent),
            optimize::JobState::Done { .. } if self.optimize.busy(item) => Some(1.0),
            _ => None,
        };
    }

    pub fn optimize_failure(&self, item: ItemId) -> Option<String> {
        return match self.optimize.status(item)? {
            optimize::JobState::Failed { reason } => Some(reason),
            _ => None,
        };
    }

    /// Everything that is on its way, from links and from the Workshop.
    pub fn stop_downloads(&self) {
        self.pending_downloads.stop(|| {
            self.downloads.stop();
            for job in self.workshop_jobs().into_iter().filter(|job| job.state.is_active()) {
                self.workshop.cancel(&job.id);
            }
        });
        crate::ui::changed();
    }

    pub fn preparing_downloads(&self) -> usize {
        return self.pending_downloads.count();
    }

    pub fn download_progress(&self) -> Vec<download::JobReport> {
        return self
            .downloads
            .reports()
            .into_iter()
            .filter(|report| {
                matches!(
                    report.state,
                    download::Phase::Queued
                        | download::Phase::Downloading
                        | download::Phase::Merging
                        | download::Phase::Importing
                )
            })
            .collect();
    }

    pub fn ensure_thumbnail(&self, item: &Item) {
        let _ = self.queue_thumbnail(item, 0, true, None);
    }

    pub fn thumbnail_demand(&self, ids: &[ItemId]) {
        self.pending_thumbnails.borrow_mut().demand(ids);
    }

    pub(crate) fn request_thumbnail(&self, item: &Item, live_position: usize) -> thumb::Admission {
        self.queue_thumbnail(item, 0, false, Some(live_position))
    }

    fn queue_thumbnail(
        &self,
        item: &Item,
        retry: u8,
        essential: bool,
        live_position: Option<usize>,
    ) -> thumb::Admission {
        use thumb::Admission;
        if self.mutation_busy()
            || item.availability == crate::model::Availability::Unavailable
            || !live_position
                .map_or_else(|| self.source_path_available(item.id), |at| self.source_path_available_at(at, item))
        {
            return Admission::Unavailable;
        }
        let Ok(directory) = self.paths.owned_cache_dir(DirKind::Thumbs, self.library.visibility(item)) else {
            return Admission::Unavailable;
        };
        let target = thumb::item_file(&directory, item);
        // Never follow a substituted cache leaf or retry an occupied invalid path.
        if !std::fs::symlink_metadata(&target).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
            return Admission::Unavailable;
        }
        let cancel = match self.pending_thumbnails.borrow_mut().admit(item.id, essential) {
            Ok(cancel) => cancel,
            Err(admission) => return admission,
        };
        let request = thumb::RenderRequest::new(item, retry);
        self.handle.spawn(async move {
            let rendered = thumb::render(request, cancel.clone()).await;
            post(Event::ThumbnailReady(rendered, cancel));
        });
        Admission::Pending
    }

    fn finish_thumbnail(&self, rendered: thumb::Rendered, token: &thumb::CancelToken) {
        let id = rendered.request.id;
        let Some((cancelled, essential)) = self.pending_thumbnails.borrow_mut().finish(id, token) else { return };
        if cancelled {
            // A departed window request never publishes art. A promoted
            // essential request can use the newly released queue slot.
            if essential
                && let Some(item) = self.library.items.iter().find(|item| item.id == id)
                && (self.is_unlocked() || !self.library.is_private(item))
            {
                let _ = self.queue_thumbnail(item, 0, true, None);
            }
            crate::ui::thumbnail_finished(rendered.request, thumb::Completion::Recheck);
            return;
        }
        if !self.verify_persistence_owner() {
            crate::ui::thumbnail_finished(rendered.request, thumb::Completion::Restricted);
            return;
        }
        if self.mutation_busy() {
            crate::ui::thumbnail_finished(rendered.request, thumb::Completion::Recheck);
            return;
        }
        let retry = match rendered.publish(&self.paths, &self.library) {
            thumb::Publication::Ready => {
                self.menu.update_popover(|| self.status_popover_state(false));
                true
            }
            thumb::Publication::Retry => {
                let wanted = essential || self.pending_thumbnails.borrow().wants(id);
                if wanted
                    && let Some(item) = self.library.items.iter().find(|item| item.id == id)
                    && (self.is_unlocked() || !self.library.is_private(item))
                    && let Some(retry) = rendered.request.next_retry(item)
                {
                    let _ = self.queue_thumbnail(item, retry, essential, None);
                    true
                } else {
                    false
                }
            }
            thumb::Publication::Discard => false,
        };
        // Thumbnail completion only affects bounded artwork, not a full
        // library projection or every unrelated row's metadata.
        crate::ui::thumbnail_finished(
            rendered.request,
            if retry { thumb::Completion::Recheck } else { thumb::Completion::Failed },
        );
    }

    fn current_item(&self) -> Option<ItemId> {
        if self.playback_redacted() {
            return None;
        }
        self.showing_item().filter(|id| self.unlocked || !self.library.is_private_id(*id))
    }

    pub(crate) fn primary_visible_item(&self) -> Option<ItemId> {
        self.current_item()
    }

    fn artwork_metrics(&self) -> Option<crate::ui::ArtworkMetrics> {
        if !self.artwork_counters_enabled {
            return None;
        }
        let mut metrics = crate::ui::artwork_metrics();
        let queue = self.pending_thumbnails.borrow();
        metrics.pending = queue.len();
        metrics.peak_pending = queue.peak;
        metrics.completed = queue.completed;
        metrics.cancelled = queue.cancelled;
        Some(metrics)
    }

    fn state(&self) -> StateReport {
        return StateReport { paused: self.paused, muted: self.settings.muted };
    }

    fn set_paused(&mut self, paused: bool) -> Response {
        if self.paused == paused {
            return ok(&self.state());
        }
        self.paused = paused;
        self.restart_rotation();
        self.reapply();
        // A still picture has the same status either way, the buttons do not.
        self.sync_menu();
        crate::ui::changed();
        return ok(&self.state());
    }

    fn set_muted(&mut self, muted: bool) -> Response {
        if self.settings.muted == muted && !self.persistence_status().settings_dirty {
            return ok(&self.state());
        }
        self.settings.muted = muted;
        self.persist_settings();
        self.reapply();
        return ok(&self.state());
    }

    pub fn apply(
        &mut self,
        item: Option<&str>,
        target: &ApplyTarget,
        everywhere: bool,
        transition: Option<&proto::Transition>,
    ) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if let Err(error) = self.validate_primary_target(target, everywhere) {
            return error;
        }
        let item = match item.map(parse_item).transpose() {
            Ok(item) => item,
            Err(response) => return response,
        };
        if let Some(id) = item {
            if !self.unlocked && self.library.is_private_id(id) {
                return Response::err(ErrorCode::Locked, LOCKED);
            }
            let Some(entry) = self.library.items.iter().find(|entry| entry.id == id) else {
                return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
            };
            let external = entry.is_external();
            if !self.source_ready(id) {
                if external {
                    return Response::err(
                        ErrorCode::Media,
                        "The original file is missing or has changed. Choose it again with “Relink…”.",
                    );
                }
                return Response::err(ErrorCode::Media, NOT_CONVERTED);
            }
        }
        self.apply_target(item, target);
        if self.current_target().as_ref() == Some(target) {
            self.library.placement.shortcut_back_playlist = None;
        }
        self.replace_own_wallpaper(target, everywhere);
        if everywhere {
            for assignment in self.library.placement.spaces.values_mut() {
                assignment.item = None;
                assignment.playlist = None;
            }
        }
        self.persist_library();
        self.reapply_with(transition);
        self.restart_rotation_for(target);
        // Existing v1 "applied" remains the saved logical assignment.
        // Do not claim an attached renderer from a successful model write.
        let presented = (!self.playback_redacted() && self.current_target().as_ref() == Some(target)).then(|| {
            item.is_some_and(|id| self.primary_visible_item() == Some(id) && self.engine.primary_live_attached(id))
        });
        return ok(&serde_json::json!({
            "applied": item.map(|id| id.to_string()),
            "logical-assignment": true,
            "presented": presented,
        }));
    }

    /// One wallpaper for the desktop and the Lock Screen, saved together.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_both_checked(
        &mut self,
        id: ItemId,
        target: &ApplyTarget,
        everywhere: bool,
        time: Option<f32>,
        expected_path: Option<&str>,
        expected_modified: Option<std::time::SystemTime>,
        transition: Option<&proto::Transition>,
    ) -> Response {
        if let Some(error) = self.staging_forbidden().or_else(|| self.storage_guard()) {
            return error;
        }
        let lock = match self.lock_assignment(id, time, expected_path, expected_modified) {
            Ok(lock) => lock,
            Err(response) => return response,
        };
        let before = self.library.placement.lock.replace(lock);
        let mut response = self.apply(Some(&id.to_string()), target, everywhere, transition);
        let proto::ResponseBody::Ok { data } = &mut response.body else {
            self.library.placement.lock = before;
            return response;
        };
        data["lock"] = serde_json::json!(lock.item);
        data["time"] = serde_json::json!(lock.time);
        self.invalidate_lock_image_intent();
        self.show_lock_screen();
        response
    }

    pub fn is_unlocked(&self) -> bool {
        return self.unlocked;
    }

    pub fn lock(&mut self) {
        self.direct_assignment.invalidate();
        self.unlock_epoch += 1;
        if let Some(context) = self.unlock_pending.take() {
            auth::cancel(&context);
        }
        if !self.unlocked {
            return;
        }
        self.unlocked = false;
        self.storage_relocked();
        self.refresh_visibility();
        self.sync_idle_timer();
        self.sync_menu();
        crate::ui::changed();
    }

    pub fn request_unlock(&mut self) {
        if self.is_staging() || self.mutation_busy() {
            return;
        }
        if self.unlocked || self.unlock_pending.is_some() {
            return;
        }
        self.unlock_epoch += 1;
        let reason = self.strings.get(UNLOCK_REASON);
        self.unlock_pending = auth::evaluate(&reason, self.unlock_epoch);
    }

    fn finish_unlock(&mut self, success: bool, epoch: u64) {
        if epoch != self.unlock_epoch || self.unlock_pending.take().is_none() || !success || self.mutation_busy() {
            return;
        }
        self.unlocked = true;
        self.direct_assignment.invalidate();
        self.sync_playlist_hotkeys();
        if self.repair_playlist_assignments() {
            self.persist_library();
        }
        self.restart_rotation();
        self.reapply();
        self.sync_idle_timer();
        self.sync_menu();
        crate::ui::changed();
    }

    fn sync_idle_timer(&mut self) {
        let needed = !self.is_staging() && self.unlocked && self.settings.privacy.lock_on_idle;
        match (needed, self.idle_timer.is_some()) {
            (true, false) => self.idle_timer = Some(schedule_timer(IDLE_POLL_SECONDS, true, || Event::IdleTick)),
            (false, true) => cancel_timer(self.idle_timer.take()),
            _ => {}
        }
    }

    fn idle_tick(&mut self) {
        let limit = f64::from(self.settings.privacy.idle_minutes) * 60.0;
        if self.unlocked && self.settings.privacy.lock_on_idle && system::idle_seconds() >= limit {
            self.lock();
        }
    }

    fn rotation_settings(&self) -> (bool, u32, bool) {
        return (self.settings.auto_rotate, self.settings.rotate_minutes, self.settings.shuffle);
    }

    fn deny(&self, request: &Request) -> Option<Response> {
        if self.unlocked || !privacy::denies(&self.library, request) {
            return None;
        }
        return Some(Response::err(ErrorCode::Locked, LOCKED));
    }

    pub fn create_folder(
        &mut self,
        name: String,
        item: Option<ItemId>,
        private: Option<bool>,
    ) -> Result<Uuid, Response> {
        if self.is_staging() && private.is_some() {
            return Err(self.staging_forbidden().expect("staging"));
        }
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        if let Some(item) = item {
            let busy = self.optimizing_item(item) || self.is_rotating(item);
            new_folder_member(&self.library, self.unlocked, item, private.is_some(), busy)
                .map_err(|(code, message)| Response::err(code, message))?;
        }
        let mut next = self.library.clone();
        let id = next.create_folder(name);
        if let Some(hidden) = private {
            next.set_folder_flags(id, Some(true), Some(hidden));
        }
        if let Some(item) = item
            && next.move_items(&[item], Some(id)) != 1
        {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        }
        // Folder creation and membership are one durable proposal; a failed
        // private relocation cannot leave a created folder or a moved source.
        self.commit_privacy_candidate(next)?;
        if private.is_some() || item.is_some() {
            self.refresh_visibility();
        }
        return Ok(id);
    }

    /// Saves what the Lock Screen shows. Without a wallpaper of its own it follows the desktop.
    pub(super) fn save_lock_screen(&mut self, lock: Option<LockAssignment>) -> Response {
        let next = lock_candidate(&self.library, lock);
        if let Err(error) = self.commit_candidate(&next) {
            return Response::err(
                ErrorCode::Internal,
                if error.replaced || self.persistence.recovery_required() {
                    persistence::RECOVERY_REQUIRED
                } else {
                    "Cannot save the Lock Screen wallpaper; the previous one was kept."
                },
            );
        }
        self.library = next;
        self.invalidate_lock_image_intent();
        self.show_lock_screen();
        ok(&serde_json::json!({ "lock": lock.map(|lock| lock.item), "time": lock.map(|lock| lock.time) }))
    }

    /// Gives macOS the picture for the Lock Screen after the choice has changed.
    pub(super) fn show_lock_screen(&mut self) {
        if !self.storage_busy() {
            self.engine.refresh_desktop(&self.library, false);
            self.refresh_active_references();
        }
        if self.library.lock_screen().is_some() && self.keeps_macos_wallpaper() {
            crate::ui::offer_replacement();
        }
        crate::ui::changed();
    }

    pub fn save_style(&mut self, style: crate::model::Style, reserved: &[&str]) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let name = self.settings.appearance.add_style(style, reserved);
        self.settings.appearance.theme.clone_from(&name);
        self.refresh_wallpaper_tint();
        if !self.persist_settings_checked() {
            return Response::err(ErrorCode::Internal, self.persistence_status().error.unwrap_or(persistence::UNSAVED));
        }
        ok(&serde_json::json!({ "name": name }))
    }

    pub fn import_styles(&mut self, text: &str, reserved: &[&str]) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let styles = match crate::model::Style::import(text) {
            Ok(styles) => styles,
            Err(message) => return Response::err(ErrorCode::Invalid, message),
        };
        let names: Vec<String> =
            styles.into_iter().map(|style| self.settings.appearance.add_style(style, reserved)).collect();
        if let Some(last) = names.last() {
            self.settings.appearance.theme.clone_from(last);
        }
        self.refresh_wallpaper_tint();
        if !self.persist_settings_checked() {
            return Response::err(ErrorCode::Internal, self.persistence_status().error.unwrap_or(persistence::UNSAVED));
        }
        return ok(&serde_json::json!({ "imported": names }));
    }

    pub fn delete_style(&mut self, name: &str, fallback: &str) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let removed = self.settings.appearance.remove_style(name, fallback);
        if removed {
            self.refresh_wallpaper_tint();
            if !self.persist_settings_checked() {
                return Response::err(
                    ErrorCode::Internal,
                    self.persistence_status().error.unwrap_or(persistence::UNSAVED),
                );
            }
        }
        ok(&serde_json::json!({ "removed": removed }))
    }

    pub fn set_folder_icon(&mut self, id: FolderId, icon: Option<&str>) -> Response {
        if self.is_staging()
            && icon.is_some_and(|value| matches!(crate::model::Icon::parse(value), Some(crate::model::Icon::Image(_))))
        {
            return self.staging_forbidden().expect("staging");
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if let Some(value) = icon {
            match crate::model::Icon::parse(value) {
                None => return Response::err(ErrorCode::Invalid, "icon must be symbol:<name> or image:<file>.png"),
                Some(crate::model::Icon::Image(file)) if !self.paths.icons_dir().join(file).is_file() => {
                    return Response::err(ErrorCode::NotFound, "no such icon image");
                }
                Some(_) => {}
            }
        }
        if !self.library.set_folder_icon(id, icon.map(str::to_string)) {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        }
        self.persist_library();
        return ok(&serde_json::json!({ "id": id.to_string(), "icon": icon }));
    }

    pub fn import_icon(&self, path: &std::path::Path) -> Result<String, String> {
        if self.is_staging() {
            return Err("This operation is unavailable in isolated update staging.".into());
        }
        if let Some(error) = self.storage_guard()
            && let proto::ResponseBody::Err(error) = error.body
        {
            return Err(error.message);
        }
        let file = format!("{}.png", Uuid::new_v4());
        crate::media::orient::write_png(path, &self.paths.icons_dir().join(&file), ICON_PX)?;
        return Ok(format!("{}{file}", crate::model::IMAGE_PREFIX));
    }

    pub fn custom_icons(&self) -> Vec<String> {
        let mut files: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(self.paths.icons_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let value = format!("{}{name}", crate::model::IMAGE_PREFIX);
                crate::model::Icon::parse(&value)?;
                let modified = entry.metadata().and_then(|meta| meta.modified()).ok()?;
                return Some((modified, value));
            })
            .collect();
        files.sort();
        return files.into_iter().map(|(_, value)| value).collect();
    }

    pub fn remove_icon(&mut self, icon: &str) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let Some(crate::model::Icon::Image(file)) = crate::model::Icon::parse(icon) else {
            return Response::err(ErrorCode::Invalid, "icon must be symbol:<name> or image:<file>.png");
        };
        remove_quietly(&self.paths.icons_dir().join(file));
        if self.library.drop_icon(icon) > 0 {
            if !self.persist_library_checked() {
                return Response::err(
                    ErrorCode::Internal,
                    self.persistence_status().error.unwrap_or(persistence::UNSAVED),
                );
            }
        } else {
            crate::ui::changed();
        }
        ok(&serde_json::json!({ "removed": true }))
    }

    pub fn reset_item(&mut self, id: ItemId) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if !self.unlocked && self.library.is_private_id(id) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        if self.library.items.iter().find(|entry| entry.id == id).is_some_and(|entry| {
            !entry.properties.is_empty() && self.paths.managed_item_path(entry, self.library.visibility(entry)).is_err()
        }) {
            return Response::err(ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it.");
        }
        self.pending_property_assets.retain(|(item, _), _| *item != id);
        let (volume, speed) = (self.settings.volume, self.settings.speed);
        let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        entry.volume = volume;
        entry.speed = speed;
        entry.muted = true;
        entry.mode = FillMode::Fill;
        entry.modes.clear();
        let (path, changed) = (PathBuf::from(&entry.path), std::mem::take(&mut entry.properties));
        if !changed.is_empty() {
            let project = bundle::cover(&path).unwrap_or_default().project;
            for property in &project.properties {
                let Some(old) = changed.get(&property.name) else { continue };
                if property.is_given() {
                    page::discard(&path, old);
                }
                self.engine.set_property(id, &property.name, &property.value);
            }
        }
        self.persist_library();
        self.reapply();
        return ok(&serde_json::json!({ "item": id.to_string() }));
    }

    fn project(&self, id: ItemId) -> Result<(Project, BTreeMap<String, Value>), Response> {
        let Some(entry) = self.library.items.iter().find(|entry| entry.id == id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        if !entry.kind.has_settings() {
            return Err(Response::err(ErrorCode::Media, "only scenes and web pages have settings of their own"));
        }
        if !self.unlocked && self.library.is_private(entry) {
            return Err(Response::err(ErrorCode::Locked, LOCKED));
        }
        let path = self
            .paths
            .managed_item_path(entry, self.library.visibility(entry))
            .map_err(|_| Response::err(ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it."))?;
        let cover = bundle::cover(&path);
        let mut project = cover.map_err(|error| Response::err(ErrorCode::Media, error.to_string()))?.project;
        project.translate(i18n::code());
        return Ok((project, entry.properties.clone()));
    }

    fn properties_report(&self, id: ItemId) -> Result<Response, Response> {
        let (project, changed) = self.project(id)?;
        let report = |property: &Property| {
            return serde_json::json!({
                "name": property.name,
                "title": property.title,
                "value": changed.get(&property.name).unwrap_or(&property.value),
                "default": property.value,
                "control": match &property.control {
                    Control::File { .. } => serde_json::json!({ "type": "file" }),
                    Control::Folder => serde_json::json!({ "type": "folder" }),
                    Control::Switch => serde_json::json!({ "type": "switch" }),
                    Control::Color => serde_json::json!({ "type": "color" }),
                    Control::Text => serde_json::json!({ "type": "text" }),
                    Control::Slider { min, max, step } => {
                        serde_json::json!({ "type": "slider", "min": min, "max": max, "step": step })
                    }
                    Control::Choice(options) => serde_json::json!({
                        "type": "choice",
                        "options": options.iter().map(|(_, value)| value).collect::<Vec<_>>(),
                    }),
                },
            });
        };
        return Ok(ok(&project.shown(&changed).iter().map(report).collect::<Vec<_>>()));
    }

    pub fn set_property(&mut self, id: ItemId, name: &str, value: Option<Value>) -> Result<Response, Response> {
        if let Some(error) = self.staging_forbidden() {
            return Err(error);
        }
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        let (project, _) = self.project(id)?;
        let Some(property) = project.properties.iter().find(|property| property.name == name) else {
            return Err(Response::err(ErrorCode::NotFound, "no such setting"));
        };
        let value = value.unwrap_or_else(|| property.value.clone());
        let given = property.is_given();
        let source = value.as_str().map(PathBuf::from).filter(|source| given && source.is_absolute());
        let entry = self
            .library
            .items
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_ITEM))?;
        let visibility = self.library.visibility(entry);
        let folder = self
            .paths
            .managed_item_path(entry, visibility)
            .map_err(|_| Response::err(ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it."))?;
        if let Some(source) = source {
            if let Some(error) = self.media_mutation_guard() {
                return Err(error);
            }
            import::validate_external_asset(&self.paths, &source).map_err(import::ImportError::response)?;
            let name = name.to_string();
            let token = Uuid::new_v4();
            let epoch = self.unlock_epoch;
            self.pending_property_assets.insert((id, name.clone()), token);
            self.pending_property_copies += 1;
            let paths = self.paths.clone();
            self.handle.spawn(async move {
                let result = tokio::task::spawn_blocking(move || import::StagedExternalAsset::stage(&paths, &source))
                    .await
                    .unwrap_or(Err(import::ImportError::Staging));
                post(Event::FileTaken { item: id, name, folder, visibility, token, epoch, result });
            });
            crate::ui::changed();
            return Ok(ok(&serde_json::json!({"item":id.to_string(),"copying":true})));
        }
        self.pending_property_assets.remove(&(id, name.to_string()));
        let selection = (property.data(&value) != property.data(&property.value)).then_some(&value);
        if entry.properties.get(name) == selection && !self.persistence_status().library_dirty {
            return Ok(ok(&serde_json::json!({"item":id,"name":name,"value":value})));
        }
        if given {
            // File/folder author settings own copied bytes. Do not remove the
            // previous copy until the proposed relative property is durable.
            let mut next = self.library.clone();
            let entry = next
                .items
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_ITEM))?;
            let old = if property.data(&value) == property.data(&property.value) {
                entry.properties.remove(name)
            } else {
                entry.properties.insert(name.to_string(), value.clone())
            };
            if let Err(error) = self.commit_candidate(&next) {
                return Err(Response::err(
                    ErrorCode::Internal,
                    if error.replaced || self.persistence.recovery_required() {
                        persistence::RECOVERY_REQUIRED
                    } else {
                        "Cannot save the wallpaper setting; the previous setting was retained."
                    },
                ));
            }
            self.library = next;
            if let Some(old) = old.filter(|old| *old != value)
                && self.verify_persistence_owner()
            {
                page::discard(&folder, &old);
            }
            self.engine.set_property(id, name, &value);
            self.engine.refresh_desktop(&self.library, false);
            crate::ui::changed();
            return Ok(ok(&serde_json::json!({"item":id,"name":name,"value":value})));
        }
        if let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == id) {
            let old = if property.data(&value) == property.data(&property.value) {
                entry.properties.remove(name)
            } else {
                entry.properties.insert(name.to_string(), value.clone())
            };
            let _ = old;
        }
        self.engine.set_property(id, name, &value);
        // A dragged slider sends many values; the library file and the still follow once it rests.
        cancel_timer(self.save_timer.take());
        self.mark_library_pending();
        self.save_timer = Some(schedule_timer(SAVE_DELAY, false, || Event::SaveLibrary));
        if !matches!(property.control, Control::Slider { .. } | Control::Color) {
            crate::ui::changed();
        }
        return Ok(ok(
            &serde_json::json!({ "item": id.to_string(), "name": name, "value": value,"save-pending":true }),
        ));
    }

    pub fn scene_files(&self) -> Option<PathBuf> {
        if self.is_staging() {
            return None;
        }
        let chosen = self.settings.scenes.engine_folder.as_ref().map(PathBuf::from);
        return chosen.into_iter().chain([self.paths.engine_dir()]).find_map(|folder| engine_root(&folder));
    }

    fn refresh_scene_files(&mut self) {
        let folder = self.scene_files();
        self.engine.set_scene_files(folder);
    }

    pub fn problem(&self, item: ItemId) -> Option<String> {
        return self.engine.problem(item).map(str::to_string);
    }

    pub fn dispatch(&mut self, request: &Request) -> Response {
        if let Some(error) = self.staging_request_guard(request) {
            return error;
        }
        if self.persistence.privacy_recovery_required() && !request.allowed_during_privacy_recovery() {
            return Response::err(ErrorCode::Busy, persistence::PRIVACY_RECOVERY_REQUIRED);
        }
        if !storage_control::request_allowed(request)
            && let Some(error) = self.storage_guard()
        {
            return error;
        }
        if !update_control::request_allowed(request)
            && let Some(error) = self.update_mutation_guard()
        {
            return error;
        }
        if let Some(denied) = self.deny(request) {
            return denied;
        }
        let epoch = self.persistence_epoch();
        let response = self.route(request).unwrap_or_else(|response| response);
        let response = self.persistence_reply_since(epoch, response);
        // Direct Settings UI/CLI requests can change volume, title or playlist
        // without changing wallpaper playback status.
        if matches!(
            request,
            Request::LibraryRename { .. }
                | Request::LibraryMove { .. }
                | Request::LibraryRemove { .. }
                | Request::FolderLock { .. }
                | Request::FolderDelete { .. }
                | Request::PlaylistCreate { .. }
                | Request::PlaylistUpdate { .. }
                | Request::PlaylistDelete { .. }
                | Request::PlaylistAssign { .. }
                | Request::Apply { .. }
                | Request::Next { .. }
                | Request::Previous { .. }
                | Request::Random { .. }
                | Request::Pause
                | Request::Resume
                | Request::TogglePause
                | Request::Mute
                | Request::Unmute
                | Request::SetItem { .. }
        ) {
            self.menu.update_popover(|| self.status_popover_state(false));
        }
        response
    }

    #[allow(clippy::too_many_lines)]
    fn route(&mut self, request: &Request) -> Result<Response, Response> {
        return Ok(match request {
            Request::StorageGet => self.storage_status(),
            Request::PersistenceGet => ok(&self.persistence_status()),
            Request::PersistenceRetry => self.retry_persistence(),
            Request::StorageMigrate { plan, consent } => self.begin_storage_migration(plan, *consent),
            Request::StorageCancel { plan } => self.cancel_storage(plan),
            Request::Status => {
                let redacted = self.playback_redacted();
                ok(&StatusReport {
                    version: env!("CARGO_PKG_VERSION"),
                    paused: self.paused,
                    muted: self.settings.muted,
                    current: self.current_item().map(|id| id.to_string()),
                    surfaces: (!redacted).then(|| self.engine.windows().len()),
                    playing: (!redacted).then(|| self.engine.playing_count()),
                    max_pixels: self.max_display_px(),
                    app_nap_token: (!redacted).then(|| self.nap.active()),
                    paused_by: (!redacted).then(|| self.paused_by()),
                    pause_reason: if redacted { None } else { self.pause_reason().map(|reason| reason.english()) },
                    playback_redacted: redacted.then_some(true),
                    locked: !self.unlocked,
                    artwork: self.artwork_metrics(),
                    staging: self.is_staging().then_some("Isolated staging: system wallpaper rendering unavailable."),
                })
            }
            Request::Pause => self.set_paused(true),
            Request::Resume => self.set_paused(false),
            Request::TogglePause => self.set_paused(!self.paused),
            Request::Mute => self.set_muted(true),
            Request::Unmute => self.set_muted(false),
            Request::Current => ok(&self.current_report()),
            Request::LibraryList => {
                if !self.mutation_busy() {
                    self.check_list_references();
                }
                ok(&self.library_view())
            }
            Request::LibraryRemove { ids } => ok(&self.remove_items(ids)?),
            Request::LibraryRename { id, title } => {
                let id = parse_item(id)?;
                if !crate::model::valid_wallpaper_title(title) {
                    return Err(Response::err(
                        ErrorCode::Invalid,
                        self.strings.get(crate::model::WALLPAPER_TITLE_HINT),
                    ));
                }
                let title = title.trim();
                if !self.persistence_status().library_dirty
                    && self.library.items.iter().any(|item| item.id == id && item.title == title)
                {
                    return Ok(ok(&serde_json::json!({ "renamed": false })));
                }
                if !self.library.rename_item(id, title.to_string()) {
                    return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
                }
                self.persist_library();
                ok(&serde_json::json!({ "renamed": true }))
            }
            Request::LibraryMove { ids, folder } => {
                let folder = match folder {
                    Some(value) => {
                        let id = parse_folder(value)?;
                        if !self.library.has_folder(id) {
                            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER));
                        }
                        Some(id)
                    }
                    None => None,
                };
                self.move_to_folder(ids, folder)
            }
            Request::FolderCreate { name } => {
                let id = self.create_folder(name.clone(), None, None)?;
                ok(&serde_json::json!({ "id": id.to_string(), "name": name }))
            }
            Request::FolderRename { id, name } => {
                let id = parse_folder(id)?;
                if !self.library.rename_folder(id, name.clone()) {
                    return Err(Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER));
                }
                self.persist_library();
                ok(&serde_json::json!({ "id": id.to_string(), "name": name }))
            }
            Request::FolderDelete { id } => self.delete_folder(parse_folder(id)?),
            Request::PlaylistList => self.playlist_list(),
            Request::PlaylistCreate {
                name,
                items,
                interval_minutes,
                shuffle,
                auto_rotate,
                schedule,
                wait_video_end,
                change_while_paused,
                start_first,
                transition,
                hotkey,
            } => {
                let edit = playlists::playlist_edit_fields(
                    crate::model::PlaylistEdit {
                        name: Some(name.clone()),
                        interval_minutes: Some(*interval_minutes),
                        shuffle: Some(*shuffle),
                        auto_rotate: Some(*auto_rotate),
                        wait_video_end: Some(*wait_video_end),
                        change_while_paused: Some(*change_while_paused),
                        start_first: Some(*start_first),
                        transition: transition.clone(),
                        hotkey: hotkey.clone(),
                        ..Default::default()
                    },
                    Some(items),
                    Some(schedule),
                )?;
                self.playlist_create(edit)?
            }
            Request::PlaylistUpdate {
                id,
                name,
                items,
                interval_minutes,
                shuffle,
                auto_rotate,
                schedule,
                wait_video_end,
                change_while_paused,
                start_first,
                transition,
                hotkey,
                clear_transition,
                clear_hotkey,
                expected_revision,
            } => {
                let edit = playlists::playlist_edit_fields(
                    crate::model::PlaylistEdit {
                        name: name.clone(),
                        interval_minutes: *interval_minutes,
                        shuffle: *shuffle,
                        auto_rotate: *auto_rotate,
                        wait_video_end: *wait_video_end,
                        change_while_paused: *change_while_paused,
                        start_first: *start_first,
                        transition: transition.clone(),
                        hotkey: hotkey.clone(),
                        clear_transition: *clear_transition,
                        clear_hotkey: *clear_hotkey,
                        ..Default::default()
                    },
                    items.as_deref(),
                    schedule.as_ref(),
                )?;
                self.playlist_edit(id, *expected_revision, edit)?
            }
            Request::PlaylistDelete { id, expected_revision } => self.playlist_delete(id, *expected_revision)?,
            Request::PlaylistAssign { playlist, target, everywhere } => {
                self.playlist_assign(playlist.as_deref(), target, *everywhere)?
            }
            Request::FolderLock { id, locked, hidden } => self.set_folder_lock(parse_folder(id)?, *locked, *hidden),
            Request::Lock => {
                self.lock();
                ok(&serde_json::json!({ "locked": true }))
            }
            Request::DirectAssignmentTargets { item } => self.direct_assignment_targets_wire(item.as_deref()),
            Request::DirectAssignment { item, ticket, source_revision, replace_all_confirmed } => {
                let id = item.as_deref().map(parse_item).transpose()?;
                self.apply_scoped_checked(id, ticket, source_revision.as_deref(), *replace_all_confirmed)
            }
            Request::Apply { item, target, transition } => {
                self.apply(item.as_deref(), target, false, transition.as_ref())
            }
            Request::ApplyBoth { item, target, everywhere, time, transition } => {
                let id = parse_item(item)?;
                let path = self
                    .library
                    .items
                    .iter()
                    .find(|entry| entry.id == id)
                    .map(|entry| entry.path.clone())
                    .ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_ITEM))?;
                let modified = std::fs::metadata(&path).and_then(|meta| meta.modified()).ok();
                self.apply_both_checked(id, target, *everywhere, *time, Some(&path), modified, transition.as_ref())
            }
            Request::LockFollowDesktop => self.set_lock_screen(None, None, None, None),
            Request::Next { transition } => self.select(Selection::Next, transition.as_ref()),
            Request::Previous { transition } => self.select(Selection::Previous, transition.as_ref()),
            Request::Random { transition } => self.select(Selection::Random, transition.as_ref()),
            Request::SetGeometry { item, mode, geometry } => {
                let id = parse_item(item)?;
                let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == id) else {
                    return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
                };
                entry.mode = *mode;
                entry.modes.insert(*mode, *geometry);
                self.persist_library();
                self.reapply();
                ok(&serde_json::json!({ "item": id.to_string() }))
            }
            Request::SetItem { item, volume, speed, muted, still_time } => {
                self.set_item(item, *volume, *speed, *muted, *still_time)
            }
            Request::Spaces => {
                let mut data = serde_json::json!({"separate_spaces":self.engine.separate_spaces(),"topology":self.engine.spaces()});
                if self.is_staging() {
                    data["staging"] = Value::String("Synthetic staging topology; no system Spaces operation.".into());
                }
                ok(&data)
            }
            Request::Windows => {
                if self.playback_redacted() {
                    ok(&serde_json::json!({"windows":[],"nodes":[],"playback-redacted":true}))
                } else {
                    let (windows, nodes) = self.engine.diagnostic_windows(&self.library, self.unlocked);
                    ok(&serde_json::json!({"windows":windows,"nodes":nodes}))
                }
            }
            Request::Desktop => ok(&self.engine.desktop_report(self.unlocked)),
            Request::Rules => {
                if self.playback_redacted() {
                    ok(&serde_json::json!({
                        "playback-redacted": true,
                        "adaptive_fps": self.settings.adaptive_fps,
                        "limited_power": self.limited_power,
                        "scene_fps_target": self.settings.scene_fps(self.limited_power),
                        "gif_fps_limit": self.settings.adaptive_cap(self.limited_power),
                    }))
                } else {
                    ok(&self.rules_report())
                }
            }
            Request::SettingsGet => ok(&self.settings),
            Request::SettingsSet { patch } => {
                let mut candidate = self.settings.clone();
                if !apply_patch(&mut candidate, patch).map_err(|message| Response::err(ErrorCode::Invalid, message))? {
                    if self.persistence_status().settings_dirty {
                        self.persist_settings();
                    }
                    return Ok(ok(&self.settings));
                }
                if let Some(command) = applied_elsewhere(&self.settings, &candidate) {
                    return Err(Response::err(ErrorCode::Invalid, format!("change this with `lwctl {command}`")));
                }
                let previous = i18n::select_language(self.settings.language, &system::preferred_languages());
                let rotation = self.rotation_settings();
                let engine_folder = self.settings.scenes.engine_folder.clone();
                let revealed = self.reveals_desktop();
                self.settings = candidate;
                if patch.get("appearance").is_some() {
                    self.refresh_wallpaper_tint();
                }
                self.persist_settings();
                let language = i18n::select_language(self.settings.language, &system::preferred_languages());
                if language != previous {
                    i18n::set_active(language);
                    self.strings = Strings::new(language);
                    self.sync_menu();
                    crate::ui::relocalize();
                }
                if self.rotation_settings() != rotation {
                    self.restart_rotation();
                }
                if self.settings.scenes.engine_folder != engine_folder {
                    self.refresh_scene_files();
                    self.reapply();
                }
                if self.reveals_desktop() != revealed {
                    self.refresh_visibility();
                }
                self.refresh_rules();
                self.sync_idle_timer();
                self.menu.update_popover(|| self.status_popover_state(false));
                ok(&self.settings)
            }
            Request::HotkeysGet => ok(&self.hotkeys_report()),
            Request::HotkeysSet { action, combo } => self.set_hotkey(*action, combo.clone()),
            Request::LoginItemGet => ok(&serde_json::json!({ "status": system::login_item_status() })),
            Request::LoginItemSet { enabled } => self.set_login_item(*enabled),
            Request::Menu => ok(&self.menu.report()),
            Request::Optimize { id } => self.start_optimize(id)?,
            Request::OptimizeStatus { id } => self.optimize_status(id)?,
            Request::OptimizeCancel { id } => {
                let item = parse_item(id)?;
                if self.optimize.busy(item) {
                    self.optimize.cancel(item);
                    ok(&serde_json::json!({"id":id,"state":if self.optimize.busy(item){"cancelling"}else{"cancelled"}}))
                } else if let Some(state) = self.optimize.status(item) {
                    ok(&state.report(item))
                } else {
                    ok(&serde_json::json!({"id":id,"state":"cancelled"}))
                }
            }
            Request::DownloadStatus { id } => self.download_status(id),
            Request::DownloadCancel { id } => {
                self.downloads.cancel(id);
                self.workshop.cancel(id);
                ok(&serde_json::json!({ "id": id, "state": "cancelled" }))
            }
            Request::Downloads => self.download_reports(),
            Request::Quit => ok(&serde_json::json!({})),
            Request::LibraryAdd { .. }
            | Request::StoragePlan { .. }
            | Request::LibraryMakeManaged { .. }
            | Request::LibraryRelink { .. }
            | Request::Tools
            | Request::ToolsInstall { .. }
            | Request::Probe { .. }
            | Request::Download { .. }
            | Request::WorkshopSearch { .. }
            | Request::WorkshopDownload { .. }
            | Request::Rotate { .. } => Response::err(ErrorCode::Internal, "request is handled asynchronously"),
            Request::WorkshopFiles { folder: Some(folder), .. } => self.choose_scene_files(folder),
            Request::WorkshopFiles { folder: None, consent } => self.start_scene_files(*consent),
            Request::WorkshopSignOut => self.workshop_sign_out(),
            Request::FolderIcon { id, icon } => self.set_folder_icon(parse_folder(id)?, icon.as_deref()),
            Request::Properties { item } => self.properties_report(parse_item(item)?)?,
            Request::SetProperty { item, name, value } => self.set_property(parse_item(item)?, name, value.clone())?,
            Request::ItemHotkey { item, combo, scope } => {
                self.set_item_hotkey(parse_item(item)?, combo.as_deref(), *scope)
            }
        });
    }

    pub fn set_item(
        &mut self,
        item: &str,
        volume: Option<f32>,
        speed: Option<f32>,
        muted: Option<bool>,
        still_time: Option<f32>,
    ) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let id = match parse_item(item) {
            Ok(id) => id,
            Err(response) => return response,
        };
        let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        let still_time = match still_time.map(|time| snapshot_time(entry.kind, time)).transpose() {
            Ok(time) => time,
            Err(message) => return Response::err(ErrorCode::Invalid, message),
        };
        let previous = (entry.volume.to_bits(), entry.speed.to_bits(), entry.muted, entry.still_time.to_bits());
        if let Some(volume) = volume {
            entry.volume = volume.clamp(0.0, 1.0);
        }
        if let Some(speed) = speed {
            entry.speed = speed.clamp(*SPEEDS.start(), *SPEEDS.end());
        }
        if let Some(muted) = muted {
            entry.muted = muted;
        }
        if let Some(still_time) = still_time {
            entry.still_time = still_time;
        }
        let current = (entry.volume.to_bits(), entry.speed.to_bits(), entry.muted, entry.still_time.to_bits());
        if current == previous && !self.persistence_status().library_dirty {
            return ok(&serde_json::json!({ "item": id.to_string() }));
        }
        self.persist_library();
        self.reapply();
        return ok(&serde_json::json!({ "item": id.to_string() }));
    }

    pub fn set_hotkey(&mut self, action: HotkeyAction, combo: Option<String>) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let Some(text) = combo else {
            return self.bind_hotkey(action, None);
        };
        return match hotkey::parse(&text) {
            Ok(combo) => self.bind_hotkey(action, Some(combo)),
            Err(error) => Response::err(ErrorCode::Invalid, error.to_string()),
        };
    }

    pub fn restore_hotkeys(&mut self) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let defaults = proto::Hotkeys::default();
        for action in HotkeyAction::ALL {
            let _ = self.apply_binding(action, None);
        }
        let mut without = Vec::new();
        for action in HotkeyAction::ALL {
            if self.apply_binding(action, defaults.get(action).cloned()).is_err() {
                without.push(self.strings.get(hotkey::title(action)));
            }
        }
        if !self.persist_settings_checked() {
            return Response::err(ErrorCode::Internal, self.persistence_status().error.unwrap_or(persistence::UNSAVED));
        }
        if !without.is_empty() {
            let message = self.strings.format(
                "These actions have no shortcut now, because something else uses the usual one: %@.",
                &[i18n::Arg::Text(without.join(", "))],
            );
            return Response::err(ErrorCode::Invalid, message);
        }
        ok(&serde_json::json!({ "restored": true }))
    }

    pub fn hotkey_failure(&self, action: HotkeyAction) -> Option<&str> {
        return self.hotkey_failures.get(&action).map(String::as_str);
    }

    /// Why macOS did not take a shortcut, for somebody who has just chosen it.
    fn refused_shortcut(&self, error: RegisterError, combo: &KeyCombo) -> Response {
        let message = match error {
            RegisterError::TakenByOtherApp => self.strings.format(
                "%@ is already used by another app. Press another combination.",
                &[i18n::Arg::Text(hotkey::display(combo))],
            ),
            RegisterError::Failed(_) | RegisterError::Unavailable => register_message(error).to_string(),
        };
        return Response::err(ErrorCode::Invalid, message);
    }

    pub fn record_hotkey(&mut self, recording: bool) {
        if self.is_staging() {
            return;
        }
        if recording && self.mutation_busy() {
            return;
        }
        self.shortcut_recording = recording;
        for action in HotkeyAction::ALL {
            if recording {
                self.hotkeys.unregister(action);
            } else if let Some(combo) = self.settings.hotkeys.get(action)
                && let Err(error) = self.hotkeys.register(action, combo)
            {
                self.hotkey_failures.insert(action, register_message(error).to_string());
            }
        }
        if recording {
            for item in self.hotkeys.registered_items() {
                self.hotkeys.unregister_item(item);
            }
        } else {
            self.register_item_hotkeys();
        }
        self.sync_playlist_hotkeys();
    }

    fn register_item_hotkeys(&mut self) {
        if self.is_staging() {
            return;
        }
        self.item_hotkey_failures.clear();
        let bound: Vec<(ItemId, KeyCombo)> = self
            .library
            .items
            .iter()
            .filter_map(|item| item.hotkey.as_ref().map(|hotkey| (item.id, hotkey.combo.clone())))
            .collect();
        for (item, combo) in bound {
            if let Err(error) = self.hotkeys.register_item(item, &combo) {
                self.item_hotkey_failures.insert(item, register_message(error).to_string());
            }
        }
    }

    pub fn item_hotkey_failure(&self, item: ItemId) -> Option<&str> {
        return self.item_hotkey_failures.get(&item).map(String::as_str);
    }

    pub fn set_item_hotkey(&mut self, item: ItemId, combo: Option<&str>, scope: proto::HotkeyScope) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if let Err((code, message)) = item_shortcut_edit_target(&self.library, self.unlocked, item) {
            return Response::err(code, message);
        }
        let Some(text) = combo else {
            self.hotkeys.unregister_item(item);
            self.item_hotkey_failures.remove(&item);
            if let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == item) {
                entry.hotkey = None;
            }
            self.persist_library();
            return ok(&serde_json::json!({ "item": item.to_string(), "combo": null }));
        };
        let combo = match hotkey::parse(text) {
            Ok(combo) => combo,
            Err(error) => return Response::err(ErrorCode::Invalid, error.to_string()),
        };
        if let Err(error) = hotkey::validate_item(&combo, &self.settings.hotkeys) {
            return Response::err(ErrorCode::Invalid, validation_message(&self.strings, &error, &combo));
        }
        if self
            .library
            .playlists
            .iter()
            .any(|list| list.hotkey.as_ref().is_some_and(|bound| hotkey::same(bound, &combo)))
        {
            return Response::err(ErrorCode::Invalid, "This shortcut is already assigned. Choose another.");
        }
        let previous = match conflicting_item_shortcut(&self.library, self.unlocked, Some(item), &combo) {
            Ok(entry) => entry.map(|entry| (entry.id, entry.title.clone())),
            Err(message) => return Response::err(ErrorCode::Invalid, message),
        };
        if let Some((other, _)) = &previous {
            self.hotkeys.unregister_item(*other);
        }
        if let Err(error) = self.hotkeys.register_item(item, &combo) {
            if let Some((other, _)) = &previous {
                self.register_item_hotkeys_for(*other);
            }
            return self.refused_shortcut(error, &combo);
        }
        if let Some((other, _)) = &previous
            && let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == *other)
        {
            entry.hotkey = None;
        }
        self.item_hotkey_failures.remove(&item);
        if let Some(entry) = self.library.items.iter_mut().find(|entry| entry.id == item) {
            entry.hotkey = Some(crate::model::ItemHotkey { combo: combo.clone(), scope });
        }
        self.persist_library();
        let moved = previous.map(|(_, title)| {
            return self.strings.format(
                "%@ was moved from “%@”.",
                &[i18n::Arg::Text(hotkey::display(&combo)), i18n::Arg::Text(title)],
            );
        });
        return ok(&serde_json::json!({
            "item": item.to_string(),
            "combo": hotkey::format(&combo),
            "display": hotkey::display(&combo),
            "scope": scope,
            "moved": moved,
        }));
    }

    fn register_item_hotkeys_for(&mut self, item: ItemId) {
        let combo = self.library.items.iter().find(|entry| entry.id == item).and_then(|entry| entry.hotkey.clone());
        if let Some(bound) = combo
            && let Err(error) = self.hotkeys.register_item(item, &bound.combo)
        {
            self.item_hotkey_failures.insert(item, register_message(error).to_string());
        }
    }

    pub fn toggle_item(&mut self, item: ItemId) {
        if self.is_staging() || self.mutation_busy() {
            return;
        }
        let Some(entry) = self.library.items.iter().find(|entry| entry.id == item) else {
            return;
        };
        if !self.unlocked && self.library.is_private(entry) {
            return;
        }
        let Some(scope) = entry.hotkey.as_ref().map(|binding| binding.scope) else { return };
        if !self.source_ready(item) {
            return;
        }
        let placement = &self.library.placement;
        // A playlist goes on to the next wallpaper. The first press stops it here, as it does with any other wallpaper.
        let shown = self.shown_assignment();
        let plan = hotkey_toggle(
            scope,
            shown.is_some_and(|shown| shown.item == Some(item) && shown.playlist.is_none()),
            self.library.lock_screen().is_some_and(|lock| lock.item == item),
            placement.shortcut_back,
            placement.shortcut_lock_back,
        );
        if let Some(step) = plan.desktop {
            self.toggle_desktop(item, step);
        }
        if let Some(step) = plan.lock {
            self.toggle_lock_screen(item, step);
        }
    }

    fn toggle_desktop(&mut self, item: ItemId, step: DesktopMove) {
        // A stale callback or an ambiguous old Space is not an assignment.
        let Some(target) = self.current_target() else { return };
        if self.validate_primary_target(&target, false).is_err() {
            return;
        }
        let back = step != DesktopMove::Show;
        if !back {
            let shown = self.shown_assignment().cloned().unwrap_or_default();
            self.library.placement.interrupt(&shown, item);
        }
        let list = self.library.placement.shortcut_back_playlist.filter(|id| {
            back && self.library.playlist(*id).is_some() && (self.unlocked || !self.library.playlist_private(*id))
        });
        let next = step.resolve(item).filter(|id| self.library.items.iter().any(|entry| entry.id == *id));
        // The playlist may have been at this very wallpaper.
        let next = next.or(list.and(Some(item)));
        if next.is_some_and(|id| !self.unlocked && self.library.is_private_id(id)) {
            return;
        }
        if !back || next.is_some() {
            self.apply_target(next, &target);
            if let Some(list) = list {
                self.resume_playlist(list, &target);
            }
            self.persist_library();
            self.reapply();
            self.restart_rotation_for(&target);
        }
    }

    fn toggle_lock_screen(&mut self, item: ItemId, step: LockMove) {
        let next = match step {
            LockMove::Show => {
                let Some(entry) = self.library.items.iter().find(|entry| entry.id == item) else { return };
                if self.library.is_private(entry) {
                    return;
                }
                let time = references::normalized_sample_time(entry.kind, entry.duration, entry.still_time);
                self.library.placement.shortcut_lock_back =
                    self.library.placement.lock.filter(|current| current.item != item);
                Some(LockAssignment { item, time })
            }
            LockMove::Back(previous) => {
                previous.filter(|lock| self.library.items.iter().any(|entry| entry.id == lock.item))
            }
        };
        let _ = self.save_lock_screen(next);
    }

    fn shown_assignment(&self) -> Option<&crate::model::Assignment> {
        Some(self.engine.primary_live_scope()?.binding(&self.library).assignment)
    }

    // Exact qualified actual primary logical origin, never an old raw
    // empty/wildcard binding, and never Default as a guess on authority loss.
    fn current_target(&self) -> Option<ApplyTarget> {
        playback_origin(&self.library, self.engine.primary_live_scope()?)
    }

    fn bind_hotkey(&mut self, action: HotkeyAction, combo: Option<KeyCombo>) -> Response {
        if let Err(response) = self.apply_binding(action, combo) {
            return response;
        }
        self.persist_settings();
        return ok(&self.hotkeys_report());
    }

    fn apply_binding(&mut self, action: HotkeyAction, combo: Option<KeyCombo>) -> Result<(), Response> {
        let Some(combo) = combo else {
            self.hotkeys.unregister(action);
            self.settings.hotkeys.set(action, None);
            self.hotkey_failures.remove(&action);
            return Ok(());
        };
        if let Err(error) = hotkey::validate(&combo, action, &self.settings.hotkeys) {
            return Err(Response::err(ErrorCode::Invalid, validation_message(&self.strings, &error, &combo)));
        }
        if self
            .library
            .playlists
            .iter()
            .any(|list| list.hotkey.as_ref().is_some_and(|bound| hotkey::same(bound, &combo)))
        {
            return Err(Response::err(ErrorCode::Invalid, "This shortcut is already assigned. Choose another."));
        }
        if let Some(entry) = conflicting_item_shortcut(&self.library, self.unlocked, None, &combo)
            .map_err(|message| Response::err(ErrorCode::Invalid, message))?
        {
            let name = self.strings.format("“%@”", &[i18n::Arg::Text(entry.title.clone())]);
            let message = self.strings.format(
                "%@ is already used by %@. Press another combination.",
                &[i18n::Arg::Text(hotkey::display(&combo)), i18n::Arg::Text(name)],
            );
            return Err(Response::err(ErrorCode::Invalid, message));
        }
        match self.hotkeys.register(action, &combo) {
            Ok(()) => {
                self.settings.hotkeys.set(action, Some(combo));
                self.hotkey_failures.remove(&action);
                return Ok(());
            }
            Err(error) => return Err(self.refused_shortcut(error, &combo)),
        }
    }

    fn hotkeys_report(&self) -> Vec<HotkeyEntry> {
        return HotkeyAction::ALL
            .into_iter()
            .map(|action| {
                let combo = self.settings.hotkeys.get(action);
                return HotkeyEntry {
                    action,
                    combo: combo.cloned(),
                    display: combo.map(hotkey::display),
                    registered: self.hotkeys.is_registered(action),
                    conflict: self.hotkey_failures.get(&action).cloned(),
                };
            })
            .collect();
    }

    fn set_login_item(&mut self, enabled: bool) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        let status = match system::set_login_item(enabled) {
            Ok(status) => status,
            Err(message) => return Response::err(ErrorCode::Internal, message),
        };
        if matches!(status, LoginItemStatus::RequiresApproval) {
            system::open_login_items_settings();
        }
        self.settings.launch_at_login = matches!(status, LoginItemStatus::Enabled);
        self.persist_settings();
        return ok(&serde_json::json!({ "status": status }));
    }

    fn paused_by(&self) -> Vec<String> {
        let mut by = Vec::new();
        if self.paused {
            by.push("user".to_string());
        }
        if let Some(cause) = &self.verdict.cause {
            by.push(format!("rule:{}", cause.label()));
        }
        return by;
    }

    pub fn pause_reason(&self) -> Option<PauseReason> {
        if self.playback_redacted() {
            return None;
        }
        let animated = self
            .showing_item()
            .and_then(|id| self.library.items.iter().find(|item| item.id == id))
            .is_some_and(|item| item.kind != ItemKind::Image && !self.engine.is_static_gif(item.id));
        if !animated {
            return None;
        }
        if self.paused {
            return Some(PauseReason::new("Paused by you", "by you", None));
        }
        if self.verdict.action == rules::Action::KeepRunning {
            return None;
        }
        return self.verdict.cause.as_ref().map(PauseReason::from_cause);
    }

    pub fn wallpaper_status(&self) -> Option<WallpaperStatus> {
        if self.is_staging() {
            return None;
        }
        if self.persistence.privacy_recovery_required() {
            return None;
        }
        let id = self.showing_item()?;
        if self.playback_redacted() || !self.engine.primary_live_attached(id) {
            return None;
        }
        let item = self.library.items.iter().find(|item| item.id == id)?;
        let preview = self.previewing.map(|previewing| Sound::Preview { here: previewing == id });
        if item.kind == ItemKind::Image || self.engine.is_static_gif(id) || self.engine.shows_cover(id) {
            return Some(WallpaperStatus { state: PlayState::Still, reason: None, sound: preview });
        }
        let reason = self.pause_reason();
        let state = if self.engine.unloaded(id) {
            PlayState::Unloaded
        } else if reason.is_some() {
            PlayState::Paused
        } else {
            PlayState::Playing
        };
        let sound = if self.settings.muted {
            Sound::AllMuted
        } else if item.muted || item.volume <= 0.0 {
            Sound::ItemMuted
        } else {
            Sound::On
        };
        let sound = preview.or(item.has_sound().then_some(sound));
        return Some(WallpaperStatus { state, reason, sound });
    }

    fn publish_status(&mut self) {
        let status = self.wallpaper_status();
        if status != self.shown_status {
            self.shown_status = status;
            self.sync_menu();
            crate::ui::changed();
        }
    }

    fn rules_report(&self) -> RulesReport<'_> {
        return RulesReport {
            snapshot: &self.snapshot,
            action: &self.verdict,
            adaptive_fps: self.settings.adaptive_fps,
            limited_power: self.limited_power,
            scene_fps_target: self.settings.scene_fps(self.limited_power),
            gif_fps_limit: self.settings.adaptive_cap(self.limited_power),
            geometry_polling: self.geometry_timer.is_some(),
            app_nap_token: self.nap.active(),
            staging: self
                .is_staging()
                .then_some("Isolated staging: no physical playback or system power measurements."),
        };
    }

    fn current_report(&self) -> CurrentReport {
        let item = self.current_item().and_then(|id| self.library.items.iter().find(|entry| entry.id == id));
        let redacted = self.playback_redacted();
        let (rate, ready) = item.map_or((0.0, false), |entry| {
            if self.engine.primary_live_attached(entry.id) {
                (self.engine.rate_ready(entry.id).0, true)
            } else {
                (0.0, false)
            }
        });
        return CurrentReport {
            item: item.map(|entry| entry.id.to_string()),
            title: item.map(|entry| entry.title.clone()),
            kind: item.map(|entry| entry.kind),
            mode: item.map(|entry| entry.mode),
            paused: self.paused,
            muted: self.settings.muted,
            rate: (!redacted).then_some(rate),
            ready: (!redacted).then_some(ready),
            surfaces: (!redacted).then(|| self.engine.windows().len()),
            playback_redacted: redacted.then_some(true),
            staging: self.is_staging().then_some("Isolated staging: system wallpaper rendering unavailable."),
        };
    }

    fn remove_items(&mut self, ids: &[String]) -> Result<RemoveReport, Response> {
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        let parsed: Vec<ItemId> = ids.iter().map(|value| parse_item(value)).collect::<Result<_, _>>()?;
        let chosen: std::collections::HashSet<_> = parsed.iter().copied().collect();
        let removed: Vec<_> = self
            .library
            .items
            .iter()
            .filter(|item| chosen.contains(&item.id))
            .map(|item| (item.clone(), self.library.visibility(item)))
            .collect();
        if removed.is_empty() {
            return Ok(RemoveReport::default());
        }
        if !self.unlocked && removed.iter().any(|(_, visibility)| *visibility == Visibility::Private) {
            return Err(Response::err(ErrorCode::Locked, LOCKED));
        }
        // A path-changing worker must not finish into a deleted row. Wait for
        // its exact result rather than treating a cancellation request as done.
        if removed.iter().any(|(item, _)| self.optimizing_item(item.id) || self.is_rotating(item.id)) {
            return Err(Response::err(ErrorCode::Busy, BEING_CONVERTED));
        }
        // Unverified/forged rows are still removable as metadata only. They
        // never authorize a file or artwork deletion.
        let managed: std::collections::HashMap<_, _> = removed
            .iter()
            .filter_map(|(item, visibility)| {
                removal_source_proof(&self.paths, item, *visibility).map(|proof| (item.id, proof))
            })
            .collect();
        let next = removal_candidate(&self.library, &parsed, self.unlocked);
        if let Err(error) = self.commit_candidate(&next) {
            return Err(Response::err(
                ErrorCode::Internal,
                if error.replaced || self.persistence.recovery_required() {
                    persistence::RECOVERY_REQUIRED
                } else {
                    "Cannot save the removal; all wallpaper files and library entries were retained."
                },
            ));
        }
        self.library = next;
        if self.library.placement.lock.is_none() {
            self.invalidate_lock_image_intent();
        }
        self.pending_property_assets.retain(|(item, _), _| !chosen.contains(item));
        self.prune_reference_bookkeeping();
        let mut report = RemoveReport { removed: removed.len(), ..RemoveReport::default() };
        let mut cache_ids = Vec::with_capacity(removed.len());
        let mut pictures = Vec::new();
        for &(ref item, visibility) in &removed {
            self.hotkeys.unregister_item(item.id);
            self.item_hotkey_failures.remove(&item.id);
            self.engine.forget(item.id);
            // Revalidate control identity again before deleting bytes. An
            // externally replaced root is never a cleanup destination.
            if !self.verify_persistence_owner() {
                report.retained_media += usize::from(!item.is_external());
                report.retained_cache += 1;
                continue;
            }
            if !item.is_external()
                && (!managed.contains_key(&item.id)
                    || removal_source_proof(&self.paths, item, visibility).as_ref() != managed.get(&item.id))
            {
                report.retained_media += 1;
                report.retained_cache += 1;
                continue;
            }
            // macOS shows a picture from its own file, so that one goes only after the desktop has let go of it.
            if crate::engine::handed_over(item) && !self.is_staging() {
                pictures.push((item, visibility));
            } else {
                report.retained_media += usize::from(cleanup_removed_media(&self.paths, item, visibility));
            }
            cache_ids.push(item.id);
        }
        if !self.is_staging()
            && let Err(error) = self.engine.dismiss(&parsed, &pictures)
        {
            tracing::warn!(%error, "cannot delete the pictures of removed wallpapers");
            report.retained_media += pictures.len();
        }
        if !cache_ids.is_empty() {
            let mut retained = std::collections::HashSet::new();
            for visibility in [Visibility::Public, Visibility::Private] {
                if !self.verify_persistence_owner() {
                    retained.extend(cache_ids.iter().copied());
                    break;
                }
                match thumb::discard_removal_batch(&self.paths, visibility, &cache_ids) {
                    Ok(ids) => retained.extend(ids),
                    Err(error) => {
                        tracing::warn!(%error,"removed wallpaper artwork cleanup incomplete");
                        retained.extend(cache_ids.iter().copied());
                    }
                }
            }
            report.retained_cache += retained.len();
        }
        self.reapply();
        self.restart_rotation();
        crate::ui::changed();
        Ok(report)
    }

    fn apply_target(&mut self, item: Option<ItemId>, target: &ApplyTarget) {
        self.set_rotation_cursor(item, target, true);
    }

    fn selectable_ids(&self) -> Vec<ItemId> {
        return self
            .library
            .items
            .iter()
            .filter(|item| item.is_playable() && (self.unlocked || !self.library.is_private(item)))
            .map(|item| item.id)
            .collect();
    }

    fn select(&mut self, selection: Selection, transition: Option<&proto::Transition>) -> Response {
        let Some(target) = self.current_target() else {
            return unavailable_legacy_selection(self.primary_playback_protected(), || {
                self.primary_direct_assignment()
            });
        };
        self.select_on(&target, selection, transition)
    }

    fn select_on(
        &mut self,
        target: &ApplyTarget,
        selection: Selection,
        transition: Option<&proto::Transition>,
    ) -> Response {
        return self.select_on_playlist_or_library(target, selection, transition);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopMove {
    Show,
    Back(Option<ItemId>),
}

impl DesktopMove {
    fn resolve(self, item: ItemId) -> Option<ItemId> {
        return match self {
            DesktopMove::Show => Some(item),
            DesktopMove::Back(previous) => previous,
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LockMove {
    Show,
    Back(Option<LockAssignment>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Toggle {
    desktop: Option<DesktopMove>,
    lock: Option<LockMove>,
}

/// What a press of a wallpaper's own shortcut changes. With both screens the desktop decides the direction, and a Lock
/// Screen that shows something else in the meantime is left alone on the way back.
fn hotkey_toggle(
    scope: proto::HotkeyScope,
    on_desktop: bool,
    on_lock: bool,
    desktop_back: Option<ItemId>,
    lock_back: Option<LockAssignment>,
) -> Toggle {
    let desktop = if on_desktop { DesktopMove::Back(desktop_back) } else { DesktopMove::Show };
    let lock = if on_lock { LockMove::Back(lock_back) } else { LockMove::Show };
    match scope {
        proto::HotkeyScope::Desktop => Toggle { desktop: Some(desktop), lock: None },
        proto::HotkeyScope::Lock => Toggle { desktop: None, lock: Some(lock) },
        proto::HotkeyScope::Both => Toggle {
            desktop: Some(desktop),
            // An unchanged Lock Screen keeps its chosen frame and its return destination.
            lock: (on_desktop == on_lock).then_some(lock),
        },
    }
}

#[derive(Clone, Copy)]
enum Selection {
    Next,
    Previous,
    Random,
}

pub fn engine_root(folder: &std::path::Path) -> Option<PathBuf> {
    return [folder.to_path_buf(), folder.join("assets")].into_iter().find(|folder| scene::files::is_engine(folder));
}

fn register_all(hotkeys: &proto::Hotkeys) -> (Hotkeys, std::collections::BTreeMap<HotkeyAction, String>) {
    let mut registry = Hotkeys::install();
    let mut failures = std::collections::BTreeMap::new();
    for action in HotkeyAction::ALL {
        let Some(combo) = hotkeys.get(action) else { continue };
        if let Err(error) = registry.register(action, combo) {
            failures.insert(action, register_message(error).to_string());
        }
    }
    return (registry, failures);
}

// Native shortcut controls can call the editor directly, including a queued
// action captured before the target became private. Revalidate at mutation.
fn item_shortcut_edit_target(library: &Library, unlocked: bool, item: ItemId) -> Result<(), (ErrorCode, &'static str)> {
    if !unlocked && library.is_private_id(item) {
        return Err((ErrorCode::Locked, LOCKED));
    }
    if !library.items.iter().any(|entry| entry.id == item) {
        return Err((ErrorCode::NotFound, NO_SUCH_ITEM));
    }
    Ok(())
}

// Both shortcut editors must reserve a sealed private item's combination
// without returning its identity or letting a public reassignment remove it.
fn conflicting_item_shortcut<'a>(
    library: &'a Library,
    unlocked: bool,
    except: Option<ItemId>,
    combo: &KeyCombo,
) -> Result<Option<&'a Item>, &'static str> {
    let mut visible = None;
    for entry in library.items.iter().filter(|entry| {
        Some(entry.id) != except && entry.hotkey.as_ref().is_some_and(|bound| hotkey::same(&bound.combo, combo))
    }) {
        if !unlocked && library.is_private(entry) {
            return Err("This shortcut is already assigned. Choose another.");
        }
        visible = visible.or(Some(entry));
    }
    Ok(visible)
}

fn register_message(error: RegisterError) -> &'static str {
    return match error {
        RegisterError::Unavailable => "System hotkeys are unavailable in staging.",
        RegisterError::TakenByOtherApp => "taken by another app",
        RegisterError::Failed(code) => {
            tracing::warn!(code, "macOS refused a shortcut");
            "macOS refused this shortcut"
        }
    };
}

/// The command for a setting that has to be told to macOS as well. Saved alone it would change nothing.
fn applied_elsewhere(now: &Settings, next: &Settings) -> Option<&'static str> {
    if now.launch_at_login != next.launch_at_login {
        return Some("login-item set");
    }
    return (now.hotkeys != next.hotkeys).then_some("hotkeys set");
}

fn validation_message(strings: &Strings, error: &hotkey::ValidationError, combo: &KeyCombo) -> String {
    return match error {
        hotkey::ValidationError::Reserved(owner) => strings.format(
            "%@ is already used by %@. Press another combination.",
            &[crate::i18n::Arg::Text(hotkey::display(combo)), crate::i18n::Arg::Text(strings.get(owner))],
        ),
        hotkey::ValidationError::Duplicate(action) => strings.format(
            "%@ is already used by %@. Press another combination.",
            &[
                crate::i18n::Arg::Text(hotkey::display(combo)),
                crate::i18n::Arg::Text(strings.get(hotkey::title(*action))),
            ],
        ),
        hotkey::ValidationError::MissingModifier => strings.get("Needs at least one of ⌘ ⌃ ⌥, or an F-key"),
        hotkey::ValidationError::UnknownKey(_) => error.to_string(),
    };
}

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct StatusReport {
    version: &'static str,
    paused: bool,
    muted: bool,
    current: Option<String>,
    surfaces: Option<usize>,
    playing: Option<usize>,
    max_pixels: u32,
    app_nap_token: Option<bool>,
    #[serde(rename = "playback-redacted", skip_serializing_if = "Option::is_none")]
    playback_redacted: Option<bool>,
    paused_by: Option<Vec<String>>,
    pause_reason: Option<String>,
    locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork: Option<crate::ui::ArtworkMetrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    staging: Option<&'static str>,
}

#[derive(Serialize)]
// Independent diagnostic flags are part of the serialized CLI report, not mutually exclusive states.
#[allow(clippy::struct_excessive_bools)]
struct RulesReport<'a> {
    snapshot: &'a rules::Snapshot,
    action: &'a rules::Verdict,
    adaptive_fps: bool,
    limited_power: bool,
    scene_fps_target: u32,
    gif_fps_limit: Option<u32>,
    geometry_polling: bool,
    app_nap_token: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    staging: Option<&'static str>,
}

#[derive(Serialize)]
struct StateReport {
    paused: bool,
    muted: bool,
}

#[derive(Serialize)]
struct HotkeyEntry {
    action: HotkeyAction,
    combo: Option<KeyCombo>,
    display: Option<String>,
    registered: bool,
    conflict: Option<String>,
}

#[derive(Serialize)]
struct AddReport<'a> {
    added: usize,
    skipped: usize,
    results: &'a [import::PathResult],
}

#[derive(Serialize)]
struct CurrentReport {
    item: Option<String>,
    title: Option<String>,
    kind: Option<ItemKind>,
    mode: Option<FillMode>,
    paused: bool,
    muted: bool,
    rate: Option<f64>,
    ready: Option<bool>,
    surfaces: Option<usize>,
    #[serde(rename = "playback-redacted", skip_serializing_if = "Option::is_none")]
    playback_redacted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    staging: Option<&'static str>,
}

fn ok<T: Serialize>(value: &T) -> Response {
    return match serde_json::to_value(value) {
        Ok(data) => Response::ok(data),
        Err(_) => Response::err(ErrorCode::Internal, SERIALIZATION_FAILED),
    };
}

fn parse_id(value: &str, message: &'static str) -> Result<Uuid, Response> {
    return value.parse::<Uuid>().map_err(|_| Response::err(ErrorCode::Invalid, message));
}

fn checked_lock_time(entry: &Item, time: f32) -> Result<f32, &'static str> {
    if !time.is_finite()
        || time < 0.0
        || (matches!(entry.kind, ItemKind::Video | ItemKind::Gif)
            && (if entry.duration.is_finite() && entry.duration > 0.0 {
                f64::from(time) >= entry.duration
            } else {
                time > 0.0
            }))
    {
        return Err("Select a valid frame within the wallpaper duration.");
    }
    let time = snapshot_time(entry.kind, time)?;
    Ok(if matches!(entry.kind, ItemKind::Image | ItemKind::Web) { 0.0 } else { time })
}

fn snapshot_time(kind: ItemKind, seconds: f32) -> Result<f32, &'static str> {
    if !seconds.is_finite() || seconds > 31_536_000.0 {
        return Err("Invalid wallpaper snapshot time.");
    }
    if kind == ItemKind::Scene && seconds > crate::engine::scene::MAX_SNAPSHOT_TIME {
        return Err("Scene snapshots cannot simulate more than 116 seconds.");
    }
    return Ok(seconds.max(0.0));
}

fn parse_item(value: &str) -> Result<ItemId, Response> {
    return parse_id(value, INVALID_ITEM_ID);
}

fn parse_folder(value: &str) -> Result<FolderId, Response> {
    return parse_id(value, INVALID_FOLDER_ID);
}

// Folder creation by a modal is not an IPC request, so validate the stable member ID before
// any folder is inserted, including the privacy state and a concurrent media conversion.
fn new_folder_member(
    library: &Library,
    unlocked: bool,
    id: ItemId,
    private: bool,
    busy: bool,
) -> Result<(), (ErrorCode, &'static str)> {
    let item = library.items.iter().find(|item| item.id == id).ok_or((ErrorCode::NotFound, NO_SUCH_ITEM))?;
    let was_private = library.is_private(item);
    if !unlocked && (was_private || private) {
        return Err((ErrorCode::Locked, LOCKED));
    }
    if busy && was_private != private {
        return Err((ErrorCode::Busy, BEING_CONVERTED));
    }
    return Ok(());
}

fn import_destination(
    library: &Library,
    unlocked: bool,
    folder: Option<FolderId>,
) -> Result<Visibility, (ErrorCode, &'static str)> {
    if folder.is_some_and(|id| !library.has_folder(id)) {
        return Err((ErrorCode::NotFound, NO_SUCH_FOLDER));
    }
    let private = library.is_locked_folder(folder);
    if private && !unlocked {
        return Err((ErrorCode::Locked, LOCKED));
    }
    return Ok(Visibility::from(private));
}

pub(crate) fn finish_import_destination(
    library: &Library,
    unlocked: bool,
    folder: Option<FolderId>,
    original: Visibility,
) -> Result<(), (ErrorCode, &'static str)> {
    if import_destination(library, unlocked, folder)? != original {
        return Err((ErrorCode::Invalid, "Import destination changed; try again."));
    }
    return Ok(());
}

fn workshop_destination(library: &Library, folder: Option<FolderId>) -> Result<(), (ErrorCode, &'static str)> {
    if folder.is_some_and(|id| !library.has_folder(id)) {
        return Err((ErrorCode::NotFound, NO_SUCH_FOLDER));
    }
    if library.is_locked_folder(folder) {
        return Err((ErrorCode::Locked, "Workshop downloads can only go into public folders."));
    }
    return Ok(());
}

#[cfg(feature = "test-support")]
fn test_unlocked() -> bool {
    return std::env::var_os("LIVEWALL_TEST_UNLOCKED").is_some();
}

#[cfg(not(feature = "test-support"))]
fn test_unlocked() -> bool {
    return false;
}

async fn download_spec(
    url: &str,
    consent: bool,
    paths: &Paths,
    policy: probe::Policy,
    height: u32,
    av1_hw: bool,
) -> Result<download::Spec, (ErrorCode, String)> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err((ErrorCode::Invalid, "Paste a link that begins with http:// or https://.".to_string()));
    }
    let tools_dir = paths.tools_dir();
    let yt_dlp = require_tool(tools::ToolKind::YtDlp, &tools_dir, consent).await?;
    let ffmpeg = require_tool(tools::ToolKind::Ffmpeg, &tools_dir, consent).await?;
    let deno = match tools::locate(tools::ToolKind::Deno, &tools_dir) {
        Some(path) => Some(path),
        None if consent => tools::install(tools::ToolKind::Deno, &tools_dir).await.ok(),
        None => None,
    };
    return Ok(download::Spec {
        url: url.to_string(),
        yt_dlp,
        ffmpeg,
        deno,
        incoming: paths.incoming_dir(),
        media_incoming: paths.media_incoming_dir(),
        thumb_incoming: paths.private_incoming_dir(),
        policy,
        height,
        av1_hw,
    });
}

fn may_download(spec: &steam::Spec, consent: bool) -> Result<(), Response> {
    let kind = tools::ToolKind::DepotDownloader;
    if consent || tools::locate(kind, &spec.tools).is_some() {
        return Ok(());
    }
    return Err(Response::err(ErrorCode::ConsentRequired, format!("{kind} is not installed; consent required")));
}

async fn require_tool(
    kind: tools::ToolKind,
    tools_dir: &std::path::Path,
    consent: bool,
) -> Result<PathBuf, (ErrorCode, String)> {
    if let Some(path) = tools::locate(kind, tools_dir) {
        return Ok(path);
    }
    if !consent {
        return Err((ErrorCode::ConsentRequired, format!("{kind} is not installed; consent required")));
    }
    return tools::install(kind, tools_dir).await.map_err(|error| (ErrorCode::ToolMissing, error));
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub fn install(app: App) {
    APP.with(|cell| {
        *cell.borrow_mut() = Some(app);
    });
}

pub fn with<R>(body: impl FnOnce(&mut App) -> R) -> Option<R> {
    return APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.as_mut().map(body)));
}

pub fn post(event: Event) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        APP.with(|cell| {
            if let Some(app) = cell.borrow_mut().as_mut() {
                app.handle(event);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn concealed_primary_selection_has_generic_locked_denial_without_reading_typed_origin() {
        assert_eq!(
            super::unavailable_legacy_selection(true, || panic!("protected origin must not be evaluated")),
            proto::Response::err(proto::ErrorCode::Locked, super::LOCKED)
        );
        assert_eq!(
            super::unavailable_legacy_selection(false, || true),
            proto::Response::err(
                proto::ErrorCode::Busy,
                "This display has a wallpaper of its own, so there is nothing to switch."
            )
        );
        assert_eq!(
            super::unavailable_legacy_selection(false, || false),
            proto::Response::err(
                proto::ErrorCode::Busy,
                "macOS does not name this desktop now. Choose Default Wallpaper."
            )
        );
    }

    #[test]
    fn removal_manifest_candidate_preserves_original_until_commit_and_repairs_all_references() {
        use crate::model::Assignment;
        use crate::model::scoped_assignment::{
            DisplayKey, ScopedTarget, ShortcutBack, VerifiedSpaceKey, VerifiedTarget,
        };
        let item = |title: &str| -> Item {
            serde_json::from_value(serde_json::json!({"id":Uuid::new_v4(),"kind":"image","path":title,"title":title,"playable":true,"added_at":"2026-01-01T00:00:00Z"})).unwrap()
        };
        let mut lib = Library { items: vec![item("a"), item("b")], ..Default::default() };
        let a = lib.items[0].id;
        let b = lib.items[1].id;
        let list = lib
            .create_playlist(crate::model::PlaylistEdit {
                name: Some("list".into()),
                items: Some(vec![a, b]),
                ..Default::default()
            })
            .unwrap();
        lib.placement.default.item = Some(a);
        lib.placement.default.playlist = Some(list);
        lib.placement.spaces.entry("s".into()).or_default().item = Some(a);
        lib.placement.lock = Some(LockAssignment { item: a, time: 0.0 });
        lib.placement.shortcut_back = Some(a);
        lib.placement.shortcut_lock_back = lib.placement.lock;
        lib.remember(None, Some(a));
        lib.remember(Some("s"), Some(a));
        let display = |n| DisplayKey::parse(&Uuid::from_u128(n).to_string()).unwrap();
        let scope = VerifiedSpaceKey::parse(&Uuid::from_u128(12).to_string()).unwrap();
        let bound = ScopedTarget::Space { display: display(11), space: scope.clone() };
        let removed_static = ScopedTarget::Display(display(21));
        let retained_display = display(31);
        let retained = ScopedTarget::Display(retained_display.clone());
        lib.placement
            .display_targets
            .set_assignment(&bound, Assignment { item: Some(a), playlist: Some(list), ..Default::default() })
            .unwrap();
        lib.placement
            .display_targets
            .set_assignment(&removed_static, Assignment { item: Some(a), ..Default::default() })
            .unwrap();
        lib.placement
            .display_targets
            .set_assignment(&retained, Assignment { item: Some(b), ..Default::default() })
            .unwrap();
        lib.placement.display_targets.remember_public(&retained, a, true);
        assert!(
            lib.placement.display_targets.remember_shortcut(&retained, ShortcutBack { shown: b, previous: Some(a) })
        );
        let original = lib.clone();
        let removed = removal_candidate(&lib, &[a], true);
        assert_eq!(lib, original);
        assert_eq!(removed.items.len(), 1);
        assert_eq!(removed.playlist(list).unwrap().items, vec![b]);
        assert_eq!(removed.placement.default.item, Some(b));
        assert_eq!(removed.placement.default.playlist, Some(list));
        assert_eq!(removed.placement.spaces["s"].item, None);
        assert_eq!(removed.placement.lock, None);
        assert_eq!(removed.placement.shortcut_back, None);
        assert_eq!(removed.placement.shortcut_lock_back, None);
        assert_eq!(removed.placement.safe.get("s"), None);
        let bound_cursor = removed.placement.display_targets.assignment(&bound).unwrap();
        assert_eq!(bound_cursor.item, None, "detached bound playlist remains explicitly empty");
        assert_eq!(bound_cursor.playlist, Some(list));
        assert!(removed.placement.display_targets.assignment(&removed_static).is_none());
        let surviving = removed.raw_scoped_binding(Some(VerifiedTarget {
            display: &retained_display,
            space: Some(&scope),
            raw_space: Some(scope.as_str()),
        }));
        assert_eq!(surviving.assignment.item, Some(b));
        assert_eq!(surviving.safe, None);
        let mut typed = removed.placement.display_targets.clone();
        assert!(typed.take_shortcut_back(&retained, b).is_none(), "removed previous source cannot regain authority");
    }

    #[test]
    fn wire_space_observation_gate_only_admits_explicit_supported_legacy_mutations() {
        let target = ApplyTarget::Space { space: "00000000-0000-4000-8000-000000000001".into() };
        let apply = Request::Apply { item: None, target: target.clone(), transition: None };
        assert_eq!(explicit_legacy_space_request(&apply), Some(&target));
        let assignment = Request::PlaylistAssign { playlist: None, target: target.clone(), everywhere: false };
        assert_eq!(explicit_legacy_space_request(&assignment), Some(&target));
        assert!(
            explicit_legacy_space_request(&Request::PlaylistAssign { playlist: None, target, everywhere: true })
                .is_none()
        );
        assert!(
            explicit_legacy_space_request(&Request::Apply {
                item: None,
                target: ApplyTarget::Default,
                transition: None,
            })
            .is_none()
        );
        assert!(explicit_legacy_space_request(&Request::Next { transition: None }).is_none());
    }

    #[test]
    fn the_wallpapers_on_all_displays_have_controls_and_each_place_once() {
        use crate::engine::LiveScope;
        use crate::model::Assignment;
        use crate::model::scoped_assignment::{DisplayKey, ScopedTarget};
        let here = DisplayKey::parse("00000000-0000-4000-8000-000000000098").unwrap();
        let there = DisplayKey::parse("00000000-0000-4000-8000-000000000099").unwrap();
        let [first, second, dormant] = [1, 2, 3].map(|n| format!("00000000-0000-4000-8000-{n:012}"));
        let mut library = Library::default();
        let playlist = || Assignment { playlist: Some(ItemId::new_v4()), ..Assignment::default() };
        for raw in [&first, &second, &dormant] {
            library.placement.spaces.insert(raw.clone(), playlist());
        }
        let scopes = [
            LiveScope::desktop(&here, &first, true).unwrap(),
            LiveScope::desktop(&here, "", true).unwrap(),
            LiveScope::desktop(&there, &second, false).unwrap(),
            LiveScope::desktop(&there, "", false).unwrap(),
            LiveScope::display(&there, false),
        ];
        let place = |space: &str| ApplyTarget::Space { space: space.into() };
        assert_eq!(
            active_legacy_targets(&library, &scopes),
            [place(&first), ApplyTarget::Default, place(&second)],
            "a playlist of the second display runs too"
        );
        assert_eq!(playback_origin(&library, &scopes[1]), Some(ApplyTarget::Default));
        library.placement.spaces.insert(String::new(), playlist());
        assert_eq!(playback_origin(&library, &scopes[1]), Some(place("")));
        assert_eq!(
            active_legacy_targets(&library, &scopes),
            [place(&first), place(""), place(&second), ApplyTarget::Default],
            "the first desktop of the primary display has one of its own"
        );
        library.placement.display_targets.set_assignment(&ScopedTarget::Display(there), playlist()).unwrap();
        assert_eq!(active_legacy_targets(&library, &scopes), [place(&first), place(""), place(&second)]);
        assert!(active_legacy_targets(&library, []).is_empty());
    }

    #[test]
    fn a_wallpaper_goes_only_to_a_desktop_that_is_there_once() {
        let known = ["one", "two", "", spaces::ALL_SPACES, "duplicate", "duplicate"].map(String::from);
        let for_space = |space: &str| ApplyTarget::Space { space: space.into() };
        for everywhere in [false, true] {
            assert!(primary_target_admission(&ApplyTarget::Default, everywhere, &known).is_ok());
            assert!(primary_target_admission(&ApplyTarget::Default, everywhere, &[]).is_ok());
        }
        for space in ["one", "two", ""] {
            assert!(primary_target_admission(&for_space(space), false, &known).is_ok());
            assert_eq!(primary_target_admission(&for_space(space), true, &known).unwrap_err().0, ErrorCode::Invalid);
        }
        for space in [spaces::ALL_SPACES, "duplicate", "disconnected", "ONE"] {
            assert_eq!(primary_target_admission(&for_space(space), false, &known).unwrap_err().0, ErrorCode::NotFound);
            assert_eq!(primary_target_admission(&for_space(space), true, &known).unwrap_err().0, ErrorCode::Invalid);
        }
        assert!(primary_target_admission(&for_space("one"), false, &[]).is_err());
    }
    #[test]
    fn a_choice_for_the_lock_screen_does_not_change_any_desktop() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let list = Uuid::new_v4();
        let mut lib = Library::default();
        lib.placement.default.item = Some(a);
        lib.placement.default.playlist = Some(list);
        lib.placement.spaces.entry("other".into()).or_default().item = Some(a);
        lib.placement.lock = Some(LockAssignment { item: a, time: 1.0 });
        lib.placement.safe_default = Some(a);
        lib.placement.shortcut_back = Some(a);
        lib.placement.shortcut_lock_back = Some(LockAssignment { item: a, time: 0.0 });
        let chosen = Some(LockAssignment { item: b, time: 2.0 });
        let edited = lock_candidate(&lib, chosen);
        let mut expected = lib.clone();
        expected.placement.lock = chosen;
        assert_eq!(edited, expected);
        let mut cleared = lib.clone();
        cleared.placement.lock = None;
        assert_eq!(lock_candidate(&edited, None), cleared);
    }

    #[test]
    fn snapshot_time_rejects_unbounded_simulation_but_keeps_normal_media_time() {
        assert_eq!(snapshot_time(ItemKind::Video, 300.0).expect("video time").to_bits(), 300.0_f32.to_bits());
        assert_eq!(snapshot_time(ItemKind::Scene, -1.0).expect("clamped").to_bits(), 0.0_f32.to_bits());
        assert!(snapshot_time(ItemKind::Scene, 116.0).is_ok());
        assert!(snapshot_time(ItemKind::Scene, 117.0).is_err());
        assert!(snapshot_time(ItemKind::Scene, f32::MAX).is_err());
        assert!(snapshot_time(ItemKind::Video, f32::NAN).is_err());
    }

    use proto::HotkeyScope;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn desktop_shortcut_switches_to_the_wallpaper_and_back() {
        let previous = Uuid::new_v4();
        let item = Uuid::new_v4();
        let first = hotkey_toggle(HotkeyScope::Desktop, false, false, None, None);
        assert_eq!(first, Toggle { desktop: Some(DesktopMove::Show), lock: None });
        assert_eq!(first.desktop.map(|step| step.resolve(item)), Some(Some(item)));
        let second = hotkey_toggle(HotkeyScope::Desktop, true, true, Some(previous), None);
        assert_eq!(second.desktop.map(|step| step.resolve(item)), Some(Some(previous)));
        assert_eq!(second.lock, None);
        let nowhere = hotkey_toggle(HotkeyScope::Desktop, true, false, None, None);
        assert_eq!(nowhere.desktop.map(|step| step.resolve(item)), Some(None));
    }

    #[test]
    fn a_lock_screen_shortcut_brings_the_previous_lock_screen_back() {
        let previous = Some(LockAssignment { item: Uuid::new_v4(), time: 3.0 });
        for on_desktop in [false, true] {
            let show = hotkey_toggle(HotkeyScope::Lock, on_desktop, false, None, previous);
            assert_eq!(show, Toggle { desktop: None, lock: Some(LockMove::Show) });
            for back in [previous, None] {
                let second = hotkey_toggle(HotkeyScope::Lock, on_desktop, true, None, back);
                assert_eq!(second, Toggle { desktop: None, lock: Some(LockMove::Back(back)) });
            }
        }
    }

    #[test]
    fn with_both_screens_the_desktop_decides_the_direction() {
        let show = hotkey_toggle(HotkeyScope::Both, false, false, None, None);
        assert_eq!(show, Toggle { desktop: Some(DesktopMove::Show), lock: Some(LockMove::Show) });
        // The user changed just the desktop. Catching it up must not reset the existing lock frame or its history.
        let prior = Some(LockAssignment { item: Uuid::new_v4(), time: 4.5 });
        let catch_up = hotkey_toggle(HotkeyScope::Both, false, true, None, prior);
        assert_eq!(catch_up, Toggle { desktop: Some(DesktopMove::Show), lock: None });
        assert_eq!(hotkey_toggle(HotkeyScope::Both, true, true, None, prior).lock, Some(LockMove::Back(prior)));
        let back = hotkey_toggle(HotkeyScope::Both, true, true, None, None);
        assert_eq!(back, Toggle { desktop: Some(DesktopMove::Back(None)), lock: Some(LockMove::Back(None)) });
        let other = hotkey_toggle(HotkeyScope::Both, true, false, None, None);
        assert_eq!(other.lock, None, "a Lock Screen that shows something else is left alone");
    }

    #[test]
    fn shortcut_conflicts_never_reveal_or_steal_a_sealed_private_binding() {
        let mut library = Library::default();
        let make = |name: &str| -> Item {
            serde_json::from_value(serde_json::json!({"id": Uuid::new_v4(), "kind": "image", "path": name,
                "title": name, "added_at": "2026-01-01T00:00:00Z"}))
            .expect("item")
        };
        let combo = hotkey::parse("ctrl+opt+F8").expect("shortcut");
        library.items = vec![make("public"), make("secret")];
        let public = library.items[0].id;
        let secret = library.items[1].id;
        let folder = library.create_folder("private".into());
        assert!(library.set_folder_flags(folder, Some(true), Some(true)));
        library.move_items(&[secret], Some(folder));
        let binding = crate::model::ItemHotkey { combo: combo.clone(), scope: HotkeyScope::Desktop };
        library.items[1].hotkey = Some(binding.clone());
        assert_eq!(item_shortcut_edit_target(&library, false, secret), Err((ErrorCode::Locked, LOCKED)));
        assert_eq!(item_shortcut_edit_target(&library, true, secret), Ok(()));
        assert_eq!(item_shortcut_edit_target(&library, false, public), Ok(()));
        assert_eq!(item_shortcut_edit_target(&library, false, Uuid::nil()), Err((ErrorCode::NotFound, NO_SUCH_ITEM)),);

        for except in [None, Some(public)] {
            let error = conflicting_item_shortcut(&library, false, except, &combo).expect_err("sealed");
            assert_eq!(error, "This shortcut is already assigned. Choose another.");
            assert_eq!(
                conflicting_item_shortcut(&library, true, except, &combo).expect("unlocked").map(|item| item.id),
                Some(secret),
            );
        }

        // Even malformed stored duplicates cannot let a visible first match
        // hide the sealed conflict later in the library.
        library.items[0].hotkey = Some(binding);
        assert!(conflicting_item_shortcut(&library, false, None, &combo).is_err());
        assert!(library.items.iter().all(|entry| entry.hotkey.is_some()));
        library.items[1].hotkey = None;
        assert_eq!(
            conflicting_item_shortcut(&library, false, None, &combo).expect("public").map(|item| item.id),
            Some(public),
        );
        assert!(conflicting_item_shortcut(&library, false, Some(public), &combo).expect("unchanged").is_none());
    }

    #[test]
    fn new_folder_member_survives_reorder_but_rejects_removed_locked_or_busy_media() {
        let mut library = Library::default();
        let make = |name: &str| -> Item {
            serde_json::from_value(serde_json::json!({"id": Uuid::new_v4(), "kind": "image", "path": name,
                "title": name, "added_at": "2026-01-01T00:00:00Z"}))
            .expect("item")
        };
        library.items = vec![make("unrelated"), make("selected")];
        let id = library.items[1].id;
        library.items.swap(0, 1);
        assert_eq!(new_folder_member(&library, false, id, false, false), Ok(()));
        assert_eq!(new_folder_member(&library, false, id, true, false), Err((ErrorCode::Locked, LOCKED)));
        assert_eq!(new_folder_member(&library, true, id, true, true), Err((ErrorCode::Busy, BEING_CONVERTED)));
        assert_eq!(
            new_folder_member(&library, false, id, false, true),
            Ok(()),
            "same visibility needs no media relocation"
        );
        let vault = library.create_folder("vault".into());
        assert!(library.set_folder_flags(vault, Some(true), Some(true)));
        library.move_items(&[id], Some(vault));
        assert_eq!(new_folder_member(&library, false, id, false, false), Err((ErrorCode::Locked, LOCKED)));
        assert_eq!(new_folder_member(&library, true, id, false, true), Err((ErrorCode::Busy, BEING_CONVERTED)));
        library.items.retain(|item| item.id != id);
        assert_eq!(new_folder_member(&library, true, id, false, false), Err((ErrorCode::NotFound, NO_SUCH_ITEM)));
    }

    #[test]
    fn ordinary_import_uses_original_visibility_and_fails_closed_if_it_changes() {
        let mut library = Library::default();
        let folder = library.create_folder("destination".into());
        assert_eq!(import_destination(&library, false, Some(folder)), Ok(Visibility::Public));
        assert!(library.set_folder_flags(folder, Some(true), Some(true)));
        assert_eq!(import_destination(&library, true, Some(folder)), Ok(Visibility::Private));
        assert_eq!(import_destination(&library, false, Some(folder)).unwrap_err().0, ErrorCode::Locked);
        assert!(finish_import_destination(&library, true, Some(folder), Visibility::Private).is_ok());
        assert_eq!(
            finish_import_destination(&library, false, Some(folder), Visibility::Private).unwrap_err().0,
            ErrorCode::Locked
        );
        assert_eq!(
            finish_import_destination(&library, true, Some(folder), Visibility::Public).unwrap_err().0,
            ErrorCode::Invalid
        );
        library.set_folder_flags(folder, Some(false), None);
        assert_eq!(
            finish_import_destination(&library, true, Some(folder), Visibility::Private).unwrap_err().0,
            ErrorCode::Invalid
        );
        library.folders.clear();
        assert_eq!(
            finish_import_destination(&library, true, Some(folder), Visibility::Public).unwrap_err().0,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn workshop_destination_must_still_exist_and_remain_public() {
        let mut library = Library::default();
        let folder = library.create_folder("destination".into());
        assert!(workshop_destination(&library, Some(folder)).is_ok());
        assert!(workshop_destination(&library, None).is_ok());
        assert_eq!(workshop_destination(&library, Some(Uuid::new_v4())).unwrap_err().0, ErrorCode::NotFound);
        assert!(library.set_folder_flags(folder, Some(true), Some(true)));
        assert_eq!(workshop_destination(&library, Some(folder)).unwrap_err().0, ErrorCode::Locked);
        library.folders.clear();
        assert_eq!(workshop_destination(&library, Some(folder)).unwrap_err().0, ErrorCode::NotFound);
    }

    #[test]
    fn a_shortcut_finds_both_earlier_screens_after_a_restart() {
        let (before, shortcut) = (Uuid::new_v4(), Uuid::new_v4());
        let earlier_lock = LockAssignment { item: before, time: 2.0 };
        let mut library = Library::default();
        library.placement.default.item = Some(shortcut);
        library.placement.lock = Some(LockAssignment { item: shortcut, time: 0.0 });
        library.placement.shortcut_back = Some(before);
        library.placement.shortcut_lock_back = Some(earlier_lock);
        let restarted: Library = serde_json::from_str(&serde_json::to_string(&library).expect("save")).expect("load");
        assert_eq!(restarted, library);
        let back = hotkey_toggle(
            HotkeyScope::Both,
            true,
            true,
            restarted.placement.shortcut_back,
            restarted.placement.shortcut_lock_back,
        );
        assert_eq!(back.desktop.map(|step| step.resolve(shortcut)), Some(Some(before)));
        assert_eq!(back.lock, Some(LockMove::Back(Some(earlier_lock))));
        let empty = serde_json::to_string(&Library::default()).expect("save");
        assert!(!empty.contains("shortcut"), "{empty}");
        let older: Library = serde_json::from_str(r#"{"placement":{"default":{"item":null}}}"#).expect("older");
        assert!(older.placement.shortcut_back.is_none() && older.placement.shortcut_lock_back.is_none());
    }

    #[test]
    fn settings_that_macos_has_to_know_have_commands_of_their_own() {
        let now = Settings::default();
        assert_eq!(applied_elsewhere(&now, &Settings { volume: 0.5, ..now.clone() }), None);
        let login = Settings { launch_at_login: !now.launch_at_login, ..now.clone() };
        assert_eq!(applied_elsewhere(&now, &login), Some("login-item set"));
        let mut keys = now.clone();
        keys.hotkeys.set(HotkeyAction::Next, None);
        assert_eq!(applied_elsewhere(&now, &keys), Some("hotkeys set"));
    }

    #[test]
    fn a_shortcut_remembers_the_playlist_it_interrupts() {
        let [shown, by] = [(); 2].map(|()| Uuid::new_v4());
        let mut library = Library::default();
        let list = library
            .create_playlist(crate::model::PlaylistEdit { name: Some("Rain".into()), ..Default::default() })
            .expect("playlist");
        let playing = crate::model::Assignment { item: Some(shown), playlist: Some(list), ..Default::default() };
        library.placement.interrupt(&playing, by);
        assert_eq!(library.placement.shortcut_back, Some(shown));
        assert_eq!(library.placement.shortcut_back_playlist, Some(list));
        let restarted: Library = serde_json::from_str(&serde_json::to_string(&library).expect("save")).expect("load");
        assert_eq!(restarted, library);
        library.placement.interrupt(&crate::model::Assignment { item: Some(by), ..playing }, by);
        assert_eq!(library.placement.shortcut_back, None, "the playlist was at this very wallpaper");
        assert_eq!(library.placement.shortcut_back_playlist, Some(list));
        library.delete_playlist(list, None).expect("delete");
        assert_eq!(library.placement.shortcut_back_playlist, None);
        library.placement.interrupt(&crate::model::Assignment { item: Some(shown), ..Default::default() }, by);
        assert_eq!((library.placement.shortcut_back, library.placement.shortcut_back_playlist), (Some(shown), None));
    }
}

#[cfg(test)]
#[path = "app/app_lock_stress.rs"]
mod app_lock_stress;
