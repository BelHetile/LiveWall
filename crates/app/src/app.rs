use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSApplication;
use objc2_foundation::NSTimer;
use objc2_local_authentication::LAContext;
use proto::{ErrorCode, HotkeyAction, Request, Response};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::download;
use crate::engine::Engine;
use crate::engine::page::PageEvent;
use crate::engine::scene::{SceneEvent, SceneNews, SceneUpdate};
use crate::i18n;
use crate::import;
use crate::media::optimize;
use crate::menu::{Menu, MenuAction, MenuState};
use crate::model::{Browse, FolderId, Item, ItemId, Library, Settings, apply_patch};
use crate::paths::Paths;
use crate::platform::hotkeys::{Hotkeys, Owner};
use crate::platform::observe::Observers;
use crate::platform::pointer::PointerEvent;
use crate::platform::spaces::SurfaceKey;
use crate::platform::system::{self, LoginItemStatus};
use crate::playlist::PlaylistId;
use crate::process;
use crate::rules;
use crate::store;

use self::privacy::current_title;
use self::route::ok;
use self::shortcuts::register_all;

mod audio;
mod library;
mod media;
mod media_jobs;
mod placement;
mod playback;
mod playlists;
mod privacy;
mod properties;
mod route;
mod shop;
mod shortcuts;
mod status;

pub use placement::Parts;
pub use privacy::{visible_folders, visible_items};
pub use status::{PlayState, Sound, WallpaperStatus};

const LOCKED: &str = i18n::key("locked");
const EMPTY_NAME: &str = i18n::key("the name is empty");
const NO_SUCH_ITEM: &str = i18n::key("no such item");
const NO_SUCH_FOLDER: &str = i18n::key("no such folder");

pub enum Event {
    Request(Request, oneshot::Sender<Response>),
    Quit,
    DisplayChanged,
    SpacesChanged,
    FrontmostChanged,
    DisplayAsleep(bool),
    LowPowerChanged,
    ThermalChanged,
    ScreensaverChanged(bool),
    SystemWake,
    Pointer(PointerEvent),
    OcclusionChanged,
    OcclusionSettled,
    WakeCheck {
        item: ItemId,
    },
    GeometryTick,
    IdleTick,
    PlaylistTick,
    ClockChanged,
    UnlockResult {
        success: bool,
        epoch: u64,
    },
    VideoLoaded {
        item: ItemId,
    },
    VideoEnded {
        item: ItemId,
    },
    GifTick {
        item: ItemId,
    },
    Page(PageEvent),
    Scene(SceneEvent),
    StillReady {
        item: ItemId,
        path: PathBuf,
    },
    StillFailed {
        path: String,
    },
    DesktopVerify,
    ScreenLocked,
    ScreenUnlocked,
    VideoUnloadTick {
        item: ItemId,
    },
    CoverTick {
        item: ItemId,
    },
    TransitionDone {
        key: SurfaceKey,
    },
    Hotkey(HotkeyAction),
    BoundHotkey(u32),
    Menu(MenuAction),
    PlayPlaylist(PlaylistId),
    StopPlaylist,
    ImportDone {
        report: import::Report,
        folder: Option<FolderId>,
        reply: oneshot::Sender<Response>,
    },
    OptimizeDone {
        item: ItemId,
        result: Result<optimize::Optimized, String>,
    },
    DownloadImported {
        job: String,
        items: Vec<Item>,
    },
    DownloadResolved,
    DownloadFailed {
        reason: String,
    },
    Reply(Request, Response),
    Workshop(crate::ui::workshop::Command),
    WorkshopEvent(crate::ui::workshop::Event),
    WorkshopSignedIn(workshop::SteamSession),
    WorkshopSessionReady {
        session: workshop::SteamSession,
    },
    WorkshopSessionUnavailable(crate::ui::workshop::Failure),
    WorkshopSessionStale {
        number: u64,
        command: crate::ui::workshop::Command,
    },
    WorkshopJobDone {
        id: u64,
        status: workshop::JobStatus<workshop::Installed>,
    },
    WorkshopImported {
        id: u64,
        report: import::Report,
        base: Option<u64>,
    },
    WorkshopAssetsDone,
    WorkshopPreview {
        url: String,
        result: Result<Vec<u8>, crate::ui::workshop::Failure>,
    },
    AudioTick,
    MediaTick,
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
    low_power: bool,
    thermal_hot: bool,
    snapshot: rules::Snapshot,
    verdict: rules::Verdict,
    geometry_timer: Option<Retained<NSTimer>>,
    unlocked: bool,
    unlock_pending: Option<Retained<LAContext>>,
    unlock_epoch: u64,
    idle_timer: Option<Retained<NSTimer>>,
    playlist_timer: Option<Retained<NSTimer>>,
    engine: Engine,
    audio: audio::AudioFeed,
    media: media::MediaFeed,
    media_timer: Option<Retained<NSTimer>>,
    media_force: bool,
    nap: system::AppNap,
    _observers: Observers,
    hotkeys: Hotkeys,
    hotkey_failures: std::collections::BTreeMap<HotkeyAction, String>,
    hotkey_owner_failures: std::collections::BTreeMap<Owner, String>,
    menu: Menu,
    handle: tokio::runtime::Handle,
    optimize: Arc<optimize::Queue>,
    downloads: Arc<download::Queue>,
    preparing_downloads: usize,
    shown_status: Option<WallpaperStatus>,
    previewing: Option<ItemId>,
    previewed: HashSet<ItemId>,
    displays: usize,
    shop: shop::Runtime,
}

impl App {
    pub fn new(paths: &Paths, mtm: MainThreadMarker) -> (Self, Vec<store::Warning>) {
        let (library, library_warning) = store::load::<Library>(&paths.library_file());
        let (mut settings, settings_warning) = store::load::<Settings>(&paths.settings_file());
        settings.normalize();
        settings.launch_at_login = !crate::dev::isolated()
            && matches!(system::login_item_status(), LoginItemStatus::Enabled);
        let warnings = library_warning
            .into_iter()
            .chain(settings_warning)
            .collect();

        let (hotkeys, hotkey_failures) = register_all(&settings.hotkeys);
        let menu = Menu::install(
            mtm,
            &MenuState {
                title: current_title(&library, false, &settings.privacy),
                paused: false,
                status: None,
                muted: settings.muted,
                launch_at_login: settings.launch_at_login,
                unlocked: false,
                has_private: library.folders.iter().any(|folder| folder.locked),
                rotatable: library
                    .items
                    .iter()
                    .filter(|item| item.playable && !library.is_private(item))
                    .count()
                    > 1,
                playlists: Vec::new(),
            },
        );

        let handle = tokio::runtime::Handle::current();
        let optimize = Arc::new(optimize::Queue::new(&handle));
        let downloads = Arc::new(download::Queue::new(handle.clone()));
        let mut app = Self {
            mtm,
            paused: false,
            display_asleep: false,
            screen_locked: false,
            screensaver: false,
            low_power: system::low_power_mode(),
            thermal_hot: system::thermal_hot(),
            snapshot: rules::Snapshot::default(),
            verdict: rules::Verdict::default(),
            geometry_timer: None,
            unlocked: false,
            unlock_pending: None,
            unlock_epoch: 0,
            idle_timer: None,
            playlist_timer: None,
            library,
            settings,
            engine: Engine::new(mtm, paths),
            audio: audio::AudioFeed::new(),
            media: media::MediaFeed::new(),
            media_timer: None,
            media_force: true,
            nap: system::AppNap::new(),
            _observers: Observers::install(mtm),
            hotkeys,
            hotkey_failures,
            hotkey_owner_failures: std::collections::BTreeMap::new(),
            menu,
            handle,
            optimize,
            downloads,
            preparing_downloads: 0,
            shown_status: None,
            previewing: None,
            previewed: HashSet::new(),
            displays: system::online_display_count(),
            paths: paths.clone(),
            shop: shop::Runtime::default(),
        };
        if app.library.migrate_colors() {
            app.persist_library();
        }
        app.adopt_follow();
        app.register_bound_hotkeys();
        app.sync(false);
        app.refresh_rules();
        app.sync_idle_timer();
        app.launch_playlists();
        app.sync_menu();
        return (app, warnings);
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Quit => self.shutdown(),
            Event::Request(request, reply) => self.request(request, reply),
            Event::Hotkey(action) => self.run_hotkey(action),
            Event::BoundHotkey(id) => match self.hotkeys.owner_for(id) {
                Some(Owner::Item(item)) => self.toggle_item(item),
                Some(Owner::Playlist(playlist)) => self.play_hotkey(playlist),
                None => {}
            },
            Event::Menu(action) => self.run_menu(action),
            Event::PlayPlaylist(id) => self.play_hotkey(id),
            Event::StopPlaylist => self.stop_here(),
            Event::ImportDone {
                report,
                folder,
                reply,
            } => {
                let response = self.finish_import(&report, folder);
                let _ = reply.send(response);
            }
            Event::OptimizeDone { item, result } => self.finish_optimize(item, result),
            Event::DownloadImported { job, items } => self.finish_download_import(&job, items),
            Event::DownloadResolved => {
                self.preparing_downloads = self.preparing_downloads.saturating_sub(1);
                crate::ui::changed();
            }
            Event::DownloadFailed { reason } => crate::ui::download_failed(&reason),
            Event::Reply(request, response) => crate::ui::reply(&request, &response),
            Event::Workshop(command) => self.workshop_command(command),
            Event::WorkshopEvent(event) => self.workshop_event(event),
            Event::WorkshopSignedIn(session) => self.workshop_signed_in(session),
            Event::WorkshopSessionReady { session } => self.workshop_session_ready(session),
            Event::WorkshopSessionUnavailable(failure) => {
                self.workshop_session_unavailable(&failure);
            }
            Event::WorkshopSessionStale { number, command } => {
                self.workshop_session_stale(number, command);
            }
            Event::WorkshopJobDone { id, status } => self.workshop_job_done(id, status),
            Event::WorkshopImported { id, report, base } => {
                self.workshop_imported(id, report, base);
            }
            Event::WorkshopAssetsDone => self.workshop_assets_done(),
            Event::WorkshopPreview { url, result } => {
                self.workshop_preview_ready(&url);
                crate::ui::workshop::on_preview(&url, result);
            }
            Event::AudioTick => {
                if self.audio.tick(&mut self.engine) {
                    crate::ui::changed();
                }
                return;
            }
            Event::MediaTick => {}
            Event::UnlockResult { success, epoch } => self.finish_unlock(success, epoch),
            Event::IdleTick => self.idle_tick(),
            Event::PlaylistTick | Event::ClockChanged => self.sync_playlists(),
            Event::VideoEnded { item } => self.video_ended(item),
            Event::VideoLoaded { item } => {
                let playback = self.playback();
                self.engine.on_video_loaded(item, &self.library, &playback);
                self.refresh_power();
            }
            Event::GifTick { item } => self.engine.on_gif_tick(item),
            Event::Page(event) => {
                if page_needs_media_refresh(&event) {
                    self.media_force = true;
                }
                let update = self.engine.on_page_event(event);
                if update.still {
                    self.engine.refresh_desktop(&self.library, false);
                }
                if update.playing {
                    self.refresh_power();
                }
            }
            Event::Scene(event) => {
                if scene_needs_media_refresh(&event) {
                    self.media_force = true;
                }
                let update = self.engine.on_scene_event(event, &self.library);
                match update {
                    SceneUpdate::None => {}
                    SceneUpdate::Still => self.engine.refresh_desktop(&self.library, false),
                    SceneUpdate::Changed | SceneUpdate::Unloaded => {
                        if update == SceneUpdate::Unloaded {
                            let playback = self.playback();
                            self.engine.refresh_playback(&self.library, &playback);
                            self.refresh_power();
                        }
                        self.publish_status();
                        crate::ui::changed();
                    }
                }
            }
            Event::StillReady { item, path } => {
                self.engine
                    .on_still_ready(item, &path.to_string_lossy(), &self.library);
                self.publish_status();
                crate::ui::changed();
            }
            Event::StillFailed { path } => self.engine.on_still_failed(&path),
            Event::DesktopVerify => self.engine.on_desktop_verify(),
            Event::CoverTick { item } => self.engine.check_cover(item),
            Event::VideoUnloadTick { item } => {
                let playback = self.playback();
                self.engine.on_unload_tick(item, &self.library, &playback);
                self.publish_status();
            }
            Event::TransitionDone { key } => {
                self.engine.on_transition_done(&key);
                let playback = self.playback();
                self.engine.refresh_playback(&self.library, &playback);
                self.refresh_power();
            }
            Event::WakeCheck { item } => self.engine.on_wake_check(item),
            Event::DisplayChanged => self.on_display_changed(),
            Event::SpacesChanged => {
                self.sync(true);
                self.refresh_rules();
            }
            Event::DisplayAsleep(asleep) => self.on_display_asleep(asleep),
            Event::LowPowerChanged => {
                self.low_power = system::low_power_mode();
                self.refresh_rules();
            }
            Event::ThermalChanged => {
                self.thermal_hot = system::thermal_hot();
                self.refresh_rules();
            }
            Event::ScreensaverChanged(active) => self.on_screensaver(active),
            Event::Pointer(event) => self.engine.on_pointer(event),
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
                self.refresh_rules();
                self.engine.on_wake();
            }
            Event::FrontmostChanged | Event::GeometryTick => self.refresh_rules(),
        }
        self.sync_audio_demand();
        self.sync_menu();
    }

    fn request(&mut self, request: Request, reply: oneshot::Sender<Response>) {
        match request {
            Request::LibraryAdd { paths, folder } => {
                self.start_import(paths, folder.as_deref(), reply);
            }
            Request::Probe { path } => self.start_probe(path, reply),
            Request::Tools => self.start_tools(reply),
            Request::ToolsInstall { tool, consent } => {
                self.start_tools_install(&tool, consent, reply);
            }
            Request::Download { url, consent } => self.start_download(url, consent, reply),
            Request::WorkshopSearch { query } => self.workshop_remote_search(query, reply),
            other => {
                let response = self.dispatch(&other);
                let _ = reply.send(response);
            }
        }
    }

    fn reply_with(
        &self,
        reply: oneshot::Sender<Response>,
        work: impl Future<Output = Response> + Send + 'static,
    ) {
        self.handle.spawn(async move {
            let _ = reply.send(work.await);
        });
    }

    pub fn submit(&mut self, request: Request) {
        let (reply, receiver) = oneshot::channel();
        let echo = request.clone();
        self.request(request, reply);
        self.handle.spawn(async move {
            if let Ok(response) = receiver.await {
                post(Event::Reply(echo, response));
            }
        });
    }

    fn shutdown(&mut self) {
        self.wind_down();
        quit(self.mtm);
    }

    fn wind_down(&mut self) {
        self.workshop_wind_down();
        self.media.shutdown();
        crate::platform::cancel_timer(self.media_timer.take());
        self.audio.shutdown();
        self.engine.shutdown_scenes();
        if !crate::dev::isolated() {
            self.engine.restore_desktop();
            process::kill_all();
        }
        crate::ui::dismiss_sheets();
    }

    fn sync_menu(&self) {
        self.menu.update(&MenuState {
            title: current_title(&self.library, self.unlocked, &self.settings.privacy),
            paused: self.paused,
            status: self.pause_reason().map(|reason| reason.text()),
            muted: self.settings.muted,
            launch_at_login: self.settings.launch_at_login,
            unlocked: self.unlocked,
            has_private: self.library.folders.iter().any(|folder| folder.locked),
            rotatable: self
                .steppable()
                .unwrap_or_else(|| self.selectable_ids().len() > 1),
            playlists: self.menu_playlists(),
        });
    }

    fn persist_library(&self) {
        if let Err(error) = store::save(&self.paths.library_file(), &self.library) {
            tracing::warn!(%error, "cannot save library");
        }
        self.sync_menu();
        if crate::ui::workshop::is_open() {
            crate::ui::workshop::sync_library(self.workshop_library());
        }
        crate::ui::changed();
    }

    fn save_and_reapply(&mut self) {
        self.persist_library();
        self.reapply();
    }

    fn commit(&mut self, transition: Option<&proto::Transition>) {
        self.persist_library();
        self.reapply_with(transition);
        self.sync_playlists();
    }

    fn save_settings(&self) {
        if let Err(error) = store::save(&self.paths.settings_file(), &self.settings) {
            tracing::warn!(%error, "cannot save settings");
        }
    }

    fn persist_settings(&self) {
        self.save_settings();
        crate::ui::changed();
    }

    pub fn library(&self) -> &Library {
        return &self.library;
    }

    pub fn settings(&self) -> &Settings {
        return &self.settings;
    }

    pub fn set_browse(&mut self, browse: Browse) {
        self.settings.browse = browse;
        self.save_settings();
    }

    pub fn paused(&self) -> bool {
        return self.paused;
    }

    pub fn scene_state(&self, item: ItemId) -> Option<&crate::engine::scene::SceneUiState> {
        return self.engine.scene_state(item);
    }

    pub fn audio_status(&self) -> &crate::platform::audio::CaptureStatus {
        return self.audio.status();
    }

    pub fn paths(&self) -> &Paths {
        return &self.paths;
    }

    fn set_login_item(&mut self, enabled: bool) -> Response {
        if crate::dev::isolated() {
            self.settings.launch_at_login = false;
            self.persist_settings();
            return ok(&serde_json::json!({ "status": LoginItemStatus::NotRegistered }));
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

    fn update_settings(&mut self, patch: &Value) -> Result<Response, Response> {
        let assets = self.scene_assets();
        if let Err(message) = apply_patch(&mut self.settings, patch) {
            return Err(Response::err(ErrorCode::Invalid, message));
        }
        self.persist_settings();
        self.refresh_rules();
        self.sync_idle_timer();
        if self.scene_assets() != assets {
            self.retry_scenes_without_assets();
        }
        return Ok(route::ok(&self.settings));
    }
}

fn page_needs_media_refresh(event: &PageEvent) -> bool {
    return match event {
        PageEvent::Loaded { .. }
        | PageEvent::Failed { .. }
        | PageEvent::Crashed { .. }
        | PageEvent::DetachDeadline { .. } => true,
        PageEvent::Message { text, .. } => text.contains("mediaSubscribed"),
        PageEvent::Snapshot { .. } => false,
    };
}

fn scene_needs_media_refresh(event: &SceneEvent) -> bool {
    return matches!(
        event.news,
        SceneNews::Loaded { .. } | SceneNews::Usage(_) | SceneNews::Failed(_)
    );
}

static TERMINATING: AtomicBool = AtomicBool::new(false);

pub fn prepare_to_quit() -> bool {
    if TERMINATING.load(Ordering::SeqCst) {
        return true;
    }
    let ready = with(App::wind_down).is_some();
    TERMINATING.store(ready, Ordering::SeqCst);
    return ready;
}

fn quit(mtm: MainThreadMarker) {
    TERMINATING.store(true, Ordering::SeqCst);
    NSApplication::sharedApplication(mtm).terminate(None);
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
    return APP.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.as_mut().map(body))
    });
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
