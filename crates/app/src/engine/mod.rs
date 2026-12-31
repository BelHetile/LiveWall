pub(crate) mod artifacts;
pub mod catcher;
pub mod desktop;
pub mod gif;
pub mod image;
pub mod layer;
pub mod page;
pub mod scene;
pub mod still;
pub mod transition;
pub mod video;
pub mod window;

mod display;
mod multi_live;
mod node;
mod occlusion;
mod report;
pub(crate) mod restore_debt;
pub(crate) mod scoped_live;
pub(crate) mod source;
mod static_baseline;
mod stills;
mod timed;
mod transitions;
mod unload;
mod wake;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::engine::catcher::Catcher;
use crate::engine::desktop::{Desktop, Mode};
use crate::engine::display::Display;
use crate::engine::gif::GifNode;
use crate::engine::image::ImageNode;
use crate::engine::multi_live::{MultiLive, Place};
use crate::engine::node::Node;
use crate::engine::occlusion::Occlusion;
use crate::engine::page::PageNode;
use crate::engine::scene::{Change, Manner, Pace, SceneNode};
use crate::engine::scoped_live::Selection;
use crate::engine::stills::Stills;
use crate::engine::timed::Scheduled;
use crate::engine::transitions::{ActiveTransition, Waiting};
use crate::engine::unload::{COVER_LIMIT, Unload};
use crate::engine::video::VideoNode;
use crate::engine::wake::Wake;
use crate::engine::window::WallpaperWindow;
use crate::geometry::{self, Size};
use crate::model::{ItemId, ItemKind, Library};
use crate::paths::{DirKind, Paths, Visibility};
use crate::platform::pointer::{self, Watch};
use crate::platform::spaces::{self, SurfaceKey};
use crate::rules;
use crate::tint::Tint;
pub(crate) use multi_live::LiveTargetState;
use multi_live::LiveTargetStatus;
pub(crate) use static_baseline::{StaticBaselinePhase, StaticBaselineStatus};
pub(crate) use video::{VideoEndState, VideoEndWatch};

pub(crate) use scoped_live::LiveScope;

struct Surface {
    window: WallpaperWindow,
    frame: CGRect,
    scale: f64,
    /// The desktop the window is pinned to. Without one it is on all of them.
    space_number: Option<u64>,
    /// Since when it is transparent, because its wallpaper has nothing to show yet.
    hidden: Option<Instant>,
    /// On the screen now.
    active: bool,
    item: Option<ItemId>,
}
const STAGING_RENDER_WARNING: &str = "Live wallpaper rendering is unavailable in staging.";
const UPDATE_HOLD_WARNING: &str =
    "A previous update installation could not be verified. Changes are disabled until update recovery is verified.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effects {
    Native,
    Staging,
    UpdateHold,
}

// Independent effect/recovery, window lifetime and privacy flags can co-exist.
#[allow(clippy::struct_excessive_bools)]
pub struct Engine {
    mtm: MainThreadMarker,
    effects: Effects,
    cgs: spaces::Cgs,
    topology: spaces::Topology,
    display: Display,
    multi_live: MultiLive,
    /// The wallpaper of every desktop that has one, even if its file cannot be loaded.
    chosen: BTreeMap<SurfaceKey, ItemId>,
    /// The longest side every picture was decoded for.
    picture_sizes: HashMap<ItemId, u32>,
    surfaces: HashMap<SurfaceKey, Surface>,
    tint: Tint,
    nodes: HashMap<ItemId, Node>,
    desktop: Desktop,
    stills: Stills,
    unload: Unload,
    pending_starts: Vec<(SurfaceKey, ItemId)>,
    transitions: HashMap<SurfaceKey, Scheduled<ActiveTransition>>,
    waiting: Vec<Waiting>,
    playing: usize,
    occlusion: Occlusion,
    wake: Wake,
    reveal: bool,
    unlocked: bool,
    scene_files: Option<PathBuf>,
    catcher: Option<Catcher>,
    watch: Option<Watch>,
    held: bool,
}

// These independent playback and privacy flags can co-exist; none form a state enum.
#[allow(clippy::struct_excessive_bools)]
pub struct Playback {
    pub paused: bool,
    pub muted: bool,
    pub stop_after: u32,
    pub verdict: rules::Verdict,
    pub reveal: bool,
    pub unlocked: bool,
    pub silenced: Option<ItemId>,
    pub scenes: Manner,
    pub gif_fps_limit: Option<u32>,
}

impl Engine {
    pub fn new(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
        shared: std::rc::Rc<crate::app::display_inventory::SharedDisplayInventory>,
    ) -> Self {
        let effects = if crate::staging_active() { Effects::Staging } else { Effects::Native };
        Self::with_effects(mtm, paths, owner, effects, shared)
    }

    /// The caller can construct this only after the staging bundle/fixture
    /// identity was validated. Even a direct call cannot load native effects.
    #[cfg(feature = "staging-support")]
    pub(crate) fn staging(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
        _profile: &crate::staging::VerifiedProfile,
        shared: std::rc::Rc<crate::app::display_inventory::SharedDisplayInventory>,
    ) -> Self {
        Self::with_effects(mtm, paths, owner, Effects::Staging, shared)
    }

    /// Reopened production reservation: do not resolve native adapters or
    /// recover/apply any desktop state before exact target verification.
    pub(crate) fn update_hold(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
        shared: std::rc::Rc<crate::app::display_inventory::SharedDisplayInventory>,
    ) -> Self {
        Self::with_effects(mtm, paths, owner, Effects::UpdateHold, shared)
    }

    pub(super) fn update_held(&self) -> bool {
        self.effects == Effects::UpdateHold
    }

    fn with_effects(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
        effects: Effects,
        shared: std::rc::Rc<crate::app::display_inventory::SharedDisplayInventory>,
    ) -> Self {
        let inert = effects != Effects::Native;
        let (cgs, display, topology) = if inert {
            (spaces::Cgs::disabled(), Display::synthetic(), spaces::staging_topology())
        } else {
            let cgs = spaces::Cgs::load();
            let display = Display::main(mtm);
            let topology = cgs.topology(&display.uuid);
            (cgs, display, topology)
        };
        let private =
            vec![paths.control_dir().join("private"), paths.dir_for(DirKind::Wallpapers, Visibility::Private)];
        let mut owned_paths = private.clone();
        owned_paths.extend([
            paths.dir_for(DirKind::Stills, Visibility::Public),
            paths.dir_for(DirKind::Wallpapers, Visibility::Public),
            paths.control_dir().join("Wallpapers"),
        ]);
        let artifacts = owner.map(|(control, owner)| artifacts::Store::new(control, paths, owner));
        let desktop = if inert {
            Desktop::staging()
        } else {
            let api = crate::platform::desktop::DesktopApi::load();
            let mode = if topology.fallback || !api.per_space() { Mode::Screen } else { Mode::PerSpace };
            let mut desktop = Desktop::new(mode, owned_paths, private, artifacts.clone());
            // Only reads the old records. The pictures themselves have to wait for the first sync.
            desktop.recover();
            desktop
        };
        let mut stills = Stills::new(paths);
        stills.set_artifacts(artifacts);
        return Self {
            mtm,
            effects,
            cgs,
            topology,
            display,
            multi_live: MultiLive::new(shared),
            chosen: BTreeMap::new(),
            picture_sizes: HashMap::new(),
            surfaces: HashMap::new(),
            tint: Tint::Original,
            nodes: HashMap::new(),
            desktop,
            stills,
            unload: Unload::default(),
            pending_starts: Vec::new(),
            transitions: HashMap::new(),
            waiting: Vec::new(),
            playing: 0,
            occlusion: Occlusion::default(),
            wake: Wake::default(),
            reveal: true,
            unlocked: false,
            scene_files: None,
            catcher: None,
            watch: None,
            held: false,
        };
    }

    pub(crate) fn staging_unsupported(&self) -> bool {
        self.effects != Effects::Native || crate::staging_active()
    }

    pub(crate) fn set_tint(&mut self, tint: Tint) {
        if self.tint != tint {
            self.tint = tint;
            for surface in self.surfaces.values().filter(|surface| surface.item.is_some()) {
                surface.window.set_tint(tint);
            }
        }
    }

    /// After a change of the displays or desktops.
    pub fn sync(&mut self, library: &Library, playback: &Playback) {
        if self.staging_unsupported() {
            self.reveal = playback.reveal;
            self.unlocked = playback.unlocked;
            return;
        }
        self.display = Display::main(self.mtm);
        self.topology = self.cgs.topology(&self.display.uuid);
        self.multi_live.refresh(self.cgs.can_pin());
        if !self.suspend_native_if_typed(library) {
            self.desktop.set_native_gate(self.multi_live.native_gate());
        }
        self.reconcile(library, playback, None, &HashMap::new());
        self.give_pictures_back();
    }

    /// While the app does not set the picture of macOS, the user has the one he had before.
    fn give_pictures_back(&mut self) {
        if self.multi_live.attended() && self.desktop.owes_originals(!self.desktop.native_suspended()) {
            self.restore_desktop();
        }
    }

    /// The picture of macOS stays as it is until the next `sync`.
    pub(crate) fn suspend_native(&mut self) {
        self.desktop.set_native_gate(None);
    }

    /// The picture of macOS follows the wallpapers of desktops. While one is chosen for a display it is left alone.
    fn suspend_native_if_typed(&mut self, library: &Library) -> bool {
        let typed = self.multi_live.places().any(|place| place.scope.uses_typed_binding(library));
        if typed {
            self.suspend_native();
        }
        typed
    }

    /// Takes every wallpaper off the screen. The next `sync` brings them back.
    pub(crate) fn take_down(&mut self) {
        self.suspend_native();
        self.close_all();
    }

    fn close_all(&mut self) {
        let keys: Vec<_> = self.surfaces.keys().cloned().collect();
        for key in keys {
            self.remove_surface(&key);
        }
        self.prune_orphans();
        self.multi_live.clear();
        self.chosen.clear();
        self.catcher.take();
        self.watch.take();
        self.held = false;
        self.playing = 0;
        self.occlusion.clear();
    }

    pub fn reapply(
        &mut self,
        library: &Library,
        playback: &Playback,
        transition: Option<&transition::ResolvedTransition>,
    ) {
        self.reapply_scoped(library, playback, transition, &HashMap::new());
    }

    pub(crate) fn reapply_scoped(
        &mut self,
        library: &Library,
        playback: &Playback,
        transition: Option<&transition::ResolvedTransition>,
        scoped: &HashMap<String, transition::ResolvedTransition>,
    ) {
        self.suspend_native_if_typed(library);
        self.reconcile(library, playback, transition, scoped);
    }

    /// After a wallpaper was chosen for a display or taken back. The system picture is left alone.
    pub(crate) fn reapply_typed(
        &mut self,
        library: &Library,
        playback: &Playback,
        transition: &transition::ResolvedTransition,
    ) {
        self.suspend_native();
        self.reconcile(library, playback, Some(transition), &HashMap::new());
        self.give_pictures_back();
    }

    fn reconcile(
        &mut self,
        library: &Library,
        playback: &Playback,
        transition: Option<&transition::ResolvedTransition>,
        scoped: &HashMap<String, transition::ResolvedTransition>,
    ) {
        self.reveal = playback.reveal;
        self.unlocked = playback.unlocked;
        if self.staging_unsupported() {
            return;
        }
        // In one piece: a new wallpaper that reached the screen before its transition would flash.
        layer::without_actions(|| {
            self.choose(library);
            self.enlarge_pictures(library);
            // A file that was missing may be back, so every pass tries once more.
            for item in self.chosen.values().copied().collect::<BTreeSet<_>>() {
                self.ensure_node(item, library);
            }
            let mut ready = self.chosen.clone();
            ready.retain(|_, item| self.nodes.contains_key(item));
            // New windows get their wallpaper before old ones lose it, so a video that moves to another display goes on.
            self.open_windows(&ready);
            self.apply_assignments(&ready, transition.is_some() || !scoped.is_empty());
            self.close_windows_without(|key, _| ready.contains_key(key));
            self.apply_frames(library);
            self.begin_transitions(transition, scoped);
            self.show_windows();
        });
        self.update_playback(library, playback);
    }

    pub fn hide_private(&mut self, library: &Library, playback: &Playback) {
        if self.staging_unsupported() {
            self.reveal = playback.reveal;
            self.unlocked = playback.unlocked;
            return;
        }
        if !playback.reveal {
            self.finish_transitions_over(|old| library.is_private_id(old));
        }
        self.reapply(library, playback, None);
    }

    pub fn refresh_playback(&mut self, library: &Library, playback: &Playback) {
        self.update_playback(library, playback);
    }

    /// Only the currently visible desktop video is eligible for a loop-end wait.
    /// A preview, invisible Space or the outgoing transition player cannot delay it.
    pub(crate) fn watch_video_end(&self, item: ItemId, token: ItemId) -> Option<video::VideoEndWatch> {
        let (key, _) = self.surfaces.iter().find(|(_, surface)| surface.active && surface.item == Some(item))?;
        let node = self.nodes.get(&item)?.video()?;
        if !node.shows_frame(key) {
            return None;
        }
        node.watch_end(token)
    }

    pub(crate) fn video_end_state(&self, watch: &video::VideoEndWatch) -> video::VideoEndState {
        if !self.surfaces.values().any(|surface| surface.active && surface.item == Some(watch.item)) {
            return video::VideoEndState::Invalid;
        }
        self.nodes
            .get(&watch.item)
            .and_then(Node::video)
            .map_or(video::VideoEndState::Invalid, |node| node.end_state(watch))
    }

    pub fn any_playing(&self) -> bool {
        self.playing > 0
    }

    pub fn unloaded(&self, item: ItemId) -> bool {
        return self.unload.unloaded.contains_key(&item) || self.nodes.get(&item).is_some_and(Node::unloaded);
    }

    pub fn problem(&self, item: ItemId) -> Option<&str> {
        if self.update_held() {
            return Some(UPDATE_HOLD_WARNING);
        }
        if self.staging_unsupported() {
            return Some(STAGING_RENDER_WARNING);
        }
        return self.nodes.get(&item).and_then(Node::problem).or_else(|| {
            (!self.nodes.contains_key(&item) && self.chosen.values().any(|chosen| *chosen == item))
                .then_some("The wallpaper media could not be loaded.")
        });
    }

    pub fn is_static_gif(&self, item: ItemId) -> bool {
        matches!(self.nodes.get(&item), Some(Node::Gif(gif)) if gif.is_static())
    }

    pub fn shows_cover(&self, item: ItemId) -> bool {
        let waits = |scene: &SceneNode| scene.covered();
        return self.problem(item).is_some() || self.nodes.get(&item).and_then(Node::scene).is_some_and(waits);
    }

    pub fn set_scene_files(&mut self, folder: Option<PathBuf>) {
        if self.staging_unsupported() {
            return;
        }
        self.stills.set_scene_files(folder.clone());
        for scene in self.nodes.values_mut().filter_map(Node::scene_mut) {
            scene.set_engine(folder.as_deref());
        }
        self.scene_files = folder;
    }

    /// Refuse a media-root switch while a persistent still job can still
    /// read old media. The caller also checks import/conversion/preview jobs.
    pub(crate) fn prepare_privacy_move(&mut self, ids: &[ItemId]) -> std::io::Result<()> {
        if ids.iter().any(|id| self.desktop.static_baseline_blocks_item(*id)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Static screen artwork may still be in use.",
            ));
        }
        // Only affirmative readback can settle a lease. A refused operation
        // never changes the desktop, or leaves an indefinite hidden hold.
        if !self.staging_unsupported() {
            self.desktop.observe_leases(self.mtm);
            if let Some(displays) = self.multi_live.look(self.mtm) {
                self.desktop.release_removed(&displays);
                if let Some(shown) = self.desktop.pictures(&displays) {
                    self.stills.clear_known_legacy(ids, &shown)?;
                }
            }
        }
        self.stills.prepare_privacy(ids)
    }

    pub fn storage_idle(&self) -> bool {
        !self.desktop.static_baseline_held() && self.stills.idle() && !still::scene_preview_busy()
    }

    pub(crate) fn update_restore_memory_clear(&self) -> bool {
        self.desktop.update_restore_memory_clear()
    }

    /// Unlike storage relocation, an update must not suspend an issued
    /// ordinary native desktop setter before its exact readback settles.
    pub(crate) fn update_install_idle(&self) -> bool {
        self.desktop.update_install_idle(self.storage_idle())
    }

    pub(crate) fn static_baseline_status(&self) -> StaticBaselineStatus {
        self.desktop.static_baseline_status()
    }
    pub(crate) fn static_baseline_held(&self) -> bool {
        self.desktop.static_baseline_held()
    }
    pub(crate) fn static_baseline_blocks_item(&self, item: ItemId) -> bool {
        self.desktop.static_baseline_blocks_item(item)
    }
    pub(crate) fn static_baseline_revision(&self) -> Option<uuid::Uuid> {
        self.desktop.static_baseline_revision()
    }
    pub(crate) fn clear_static_baseline_plan(&mut self) {
        self.desktop.clear_static_baseline_plan();
    }
    pub(crate) fn static_baseline_authority_changed(&mut self) {
        self.desktop.static_baseline_authority_changed();
    }
    pub(crate) fn static_baseline_plan(
        &mut self,
        item: &crate::model::Item,
        paths: &Paths,
    ) -> std::io::Result<uuid::Uuid> {
        self.desktop.static_baseline_plan(self.mtm, item, paths)
    }
    pub(crate) fn static_baseline_apply(
        &mut self,
        item: &crate::model::Item,
        proof: uuid::Uuid,
        paths: &Paths,
    ) -> std::io::Result<()> {
        self.desktop.static_baseline_apply(self.mtm, item, proof, paths)
    }
    pub(crate) fn static_baseline_restore(&mut self) -> std::io::Result<()> {
        self.desktop.static_baseline_restore(self.mtm)
    }

    /// Release all live wallpaper windows, decoders, and path-bound timers
    /// while preserving the system desktop's already-applied owned stills.
    /// The caller can rebuild via `sync()` on a failed migration, or restart
    /// after a successful manifest switch (old media is retained for rollback).
    pub fn quiesce_storage(&mut self) -> bool {
        if !self.storage_idle() {
            return false;
        }
        self.freeze_for_recovery();
        true
    }

    /// Ownership/persistence loss is not a request to wait for media work.
    /// Drop every live decoder and timer even if a stale worker must still
    /// settle. Retain the system desktop's already-applied still bookkeeping.
    pub fn freeze_for_recovery(&mut self) {
        self.desktop.static_baseline_authority_changed();
        self.desktop.set_native_gate(None);
        self.stop();
    }

    /// Ordinary shutdown closes our actual live overlays and decoders first.
    /// Keep a separately verified native restore gate intact until the caller
    /// attempts the old desktop restore (or refuses/retains its durable debt).
    pub fn stop(&mut self) {
        self.stills.cancel_scene_queue();
        self.finish_transitions_over(|_| true);
        for node in self.nodes.values_mut() {
            match node {
                Node::Video(video) => video.release(),
                Node::Scene(scene) => scene.release(),
                Node::Page(page) => page.close(),
                _ => {}
            }
        }
        self.close_all();
        self.pending_starts.clear();
        self.nodes.clear();
        self.picture_sizes.clear();
        self.unload.clear();
        self.wake.clear();
    }

    pub fn set_property(&mut self, item: ItemId, name: &str, value: &serde_json::Value) {
        match self.nodes.get_mut(&item) {
            Some(Node::Scene(scene)) => scene.set_property(name, value),
            Some(Node::Page(page)) => page.set_property(name, value),
            _ => {}
        }
    }

    pub fn on_changed(&mut self, item: ItemId) -> Change {
        if self.staging_unsupported() {
            return Change::Nothing;
        }
        // The first frame and the start of the transition that brings it reach the screen together.
        let change = layer::without_actions(|| {
            let change = self.nodes.get_mut(&item).map_or(Change::Nothing, |node| node.update(self.mtm));
            if matches!(change, Change::First | Change::Failed) {
                self.begin_waiting(item);
                self.show_windows();
            }
            return change;
        });
        self.catch_clicks();
        return change;
    }

    pub fn on_page_tick(&mut self, item: ItemId, token: u64) {
        if let Some(page) = self.nodes.get_mut(&item).and_then(Node::page_mut) {
            page.tick(token);
        }
    }

    // What is on the screen now and answers to the mouse.
    fn answering(&self) -> impl Iterator<Item = &Node> {
        let shown = self.surfaces.values().filter(|surface| surface.active).filter_map(|surface| surface.item);
        return shown.filter_map(|item| self.nodes.get(&item)).filter(|node| node.answers());
    }

    fn catch_clicks(&mut self) {
        if self.staging_unsupported() {
            return;
        }
        if self.held {
            // The window that got a press gets its release too, so the catcher waits for it, but not forever.
            if !pointer::is_down() {
                self.press(false);
            }
            return;
        }
        let grip = self.answering().find_map(|node| node.grip(self.display.frame));
        if grip.is_some() && self.catcher.is_none() {
            self.catcher = Catcher::new(self.mtm);
        }
        if let Some(catcher) = &self.catcher {
            catcher.cover(grip);
        }
    }

    pub fn press(&mut self, down: bool) {
        if self.staging_unsupported() {
            return;
        }
        self.held = down;
        self.answering().for_each(|node| node.press(down));
        if !down {
            self.catch_clicks();
        }
    }

    pub fn playing_count(&self) -> usize {
        self.playing
    }

    pub fn forget(&mut self, item: ItemId) {
        self.finish_transitions_over(|old| old == item);
        for surface in self.surfaces.values_mut() {
            if surface.item == Some(item) {
                surface.window.set_tint(Tint::Original);
                surface.item = None;
            }
        }
        if let Some(node) = self.nodes.get_mut(&item) {
            node.layers_mut().clear();
        }
        self.prune_orphans();
        self.unload.forget(item);
        self.wake.forget(item);
    }

    /// The file is gone or was replaced, so nothing of it stays on the screen.
    pub(super) fn lose(&mut self, item: ItemId) {
        self.forget(item);
        self.close_windows_without(|_, surface| surface.item.is_some());
    }

    pub fn on_video_loaded(
        &mut self,
        item: ItemId,
        generation: ItemId,
        library: &Library,
        playback: &Playback,
    ) -> bool {
        if self.staging_unsupported() {
            return false;
        }
        if self.media_source(library, item).is_none() {
            self.lose(item);
            return false;
        }
        if !self
            .nodes
            .get_mut(&item)
            .and_then(Node::video_mut)
            .is_some_and(|video| video.on_loaded(self.mtm, generation))
        {
            return false;
        }
        layer::without_actions(|| self.apply_frames(library));
        self.update_playback(library, playback);
        let failed = self.problem(item).is_some() && self.begin_waiting(item);
        // An instant transition may have detached the old node after reapply counted it.
        if self.check_cover(item) || failed {
            self.refresh_playback(library, playback);
        }
        return true;
    }

    pub fn on_gif_tick(&mut self, item: ItemId, token: u64) -> bool {
        self.nodes.get_mut(&item).and_then(Node::gif_mut).is_some_and(|gif| gif.tick(token))
    }

    pub fn spaces(&self) -> &spaces::Topology {
        return &self.topology;
    }

    pub fn separate_spaces(&self) -> bool {
        if self.staging_unsupported() {
            return false;
        }
        return NSScreen::screensHaveSeparateSpaces(self.mtm);
    }

    pub fn display(&self) -> &Display {
        return &self.display;
    }

    pub fn usable_frame(&self) -> CGRect {
        if self.staging_unsupported() {
            return self.display.frame;
        }
        return self.display.usable(self.mtm);
    }

    pub fn max_display_px(&self) -> u32 {
        return self.display.max_px();
    }

    /// What the desktops show, and what they would show if its file could be loaded.
    pub(crate) fn live_items(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.chosen.values().copied().collect::<BTreeSet<_>>().into_iter()
    }

    /// Whether something on the screen now may be from a locked folder, a wallpaper that is fading out included.
    pub(crate) fn has_protected_live_material(&self, library: &Library) -> bool {
        let seen = |key: &SurfaceKey| self.surfaces.get(key).is_some_and(|surface| surface.active);
        let shown = self.nodes.iter().filter(|(_, node)| node.layers().keys().any(seen)).map(|(item, _)| *item);
        contains_protected_material(library, shown)
    }

    /// The desktop in front of the primary display.
    pub(crate) fn primary_live_scope(&self) -> Option<&LiveScope> {
        self.multi_live.primary().map(|place| &place.scope)
    }

    /// The desktop in front of every display.
    pub(crate) fn front_live_scopes(&self) -> impl Iterator<Item = &LiveScope> {
        self.multi_live.fronts().map(|place| &place.scope)
    }

    /// Every desktop of every display.
    pub(crate) fn live_scopes(&self) -> impl Iterator<Item = &LiveScope> {
        self.multi_live.places().map(|place| &place.scope)
    }

    pub(crate) fn typed_reference_items(&self, library: &Library) -> BTreeSet<ItemId> {
        self.live_scopes().filter_map(|scope| scope.typed_reference_item(library)).collect()
    }

    /// What the desktop in front of the primary display shows, or would show if its file could be loaded.
    pub(crate) fn primary_live_desired(&self, library: &Library, reveal: bool, unlocked: bool) -> Option<ItemId> {
        self.primary_live_scope()?.select(library, reveal, unlocked).item()
    }

    pub(crate) fn primary_live_attached(&self, item: ItemId) -> bool {
        self.multi_live.primary().is_some_and(|place| self.attached(&place.key, item))
    }

    /// Whether the wallpaper can be seen on this desktop.
    fn attached(&self, key: &SurfaceKey, item: ItemId) -> bool {
        self.surfaces.get(key).is_some_and(|surface| surface.hidden.is_none() && surface.item == Some(item))
            && self
                .nodes
                .get(&item)
                .is_some_and(|node| node.layers().layer(key).is_some() && node.problem().is_none() && node.ready(key))
    }

    pub(crate) fn live_render_revision(&self) -> Option<crate::platform::multi_display::TopologyRevision> {
        self.multi_live.revision()
    }

    pub(crate) fn live_display_reports(&self, library: &Library) -> Vec<LiveTargetStatus> {
        let state = |place: &Place| match place.scope.select(library, self.reveal, self.unlocked) {
            Selection::Empty => LiveTargetState::Empty,
            Selection::UnsupportedMaterial => LiveTargetState::UnsupportedMaterial,
            Selection::Item(item) if self.attached(&place.key, item) => LiveTargetState::Attached,
            Selection::Item(item) if self.nodes.get(&item).is_some_and(|node| node.problem().is_none()) => {
                LiveTargetState::Waiting
            }
            Selection::Unavailable | Selection::Item(_) => LiveTargetState::Unavailable,
        };
        let report = |place: &Place| LiveTargetStatus { scope: place.scope.clone(), state: state(place) };
        self.multi_live.fronts().map(report).collect()
    }

    fn choose(&mut self, library: &Library) {
        let chosen =
            |place: &Place| Some((place.key.clone(), place.scope.select(library, self.reveal, self.unlocked).item()?));
        self.chosen = self.multi_live.places().filter_map(chosen).collect();
    }

    /// The longest side in pixels of the largest display that shows the item.
    fn shown_px(&self, item: ItemId) -> Option<u32> {
        let shows = |place: &&Place| self.chosen.get(&place.key) == Some(&item);
        let sizes = self.multi_live.places().filter(shows).filter_map(|place| place.geometry.pixels());
        sizes.map(|(width, height)| width.max(height)).max()
    }

    /// A picture that was decoded for a smaller display than it is shown on now is decoded again.
    fn enlarge_pictures(&mut self, library: &Library) {
        let grown = |(item, made): &(&ItemId, &u32)| self.shown_px(**item).is_some_and(|needed| needed > **made);
        let small: Vec<ItemId> = self.picture_sizes.iter().filter(grown).map(|(item, _)| *item).collect();
        if small.is_empty() {
            return;
        }
        self.finish_transitions_over(|_| true);
        for item in small {
            let Some(max_px) = self.shown_px(item) else { continue };
            // The old one stays if the file cannot be read any more.
            self.picture_sizes.insert(item, max_px);
            let Some(node) = self.build_node(item, library, max_px) else { continue };
            let Some(mut old) = self.nodes.insert(item, node) else { continue };
            let keys: Vec<_> = old.layers().keys().cloned().collect();
            for key in keys {
                self.attach(item, &key);
            }
            old.layers_mut().clear();
        }
    }

    /// Every desktop with a wallpaper gets its window, and the ones that are there follow their display.
    fn open_windows(&mut self, ready: &BTreeMap<SurfaceKey, ItemId>) {
        for place in self.multi_live.places().filter(|place| ready.contains_key(&place.key)) {
            let g = place.geometry;
            let frame = CGRect::new(CGPoint::new(g.x, g.y), CGSize::new(g.width, g.height));
            if let Some(surface) = self.surfaces.get_mut(&place.key) {
                if surface.frame != frame {
                    surface.window.set_frame(frame);
                    surface.frame = frame;
                }
                if surface.space_number != place.space_number {
                    let number = surface.window.window_number();
                    if let Some(new) = place.space_number {
                        self.cgs.pin_window(number, new);
                    }
                    if let Some(old) = surface.space_number {
                        self.cgs.unpin_window(number, old);
                    }
                    surface.space_number = place.space_number;
                }
                surface.scale = g.scale;
                surface.active = place.active;
                continue;
            }
            let Some(window) = WallpaperWindow::create(self.mtm, frame, place.space_number.is_none()) else {
                continue;
            };
            // Before it is shown, so it never appears on the desktop in front.
            if let Some(space) = place.space_number {
                self.cgs.pin_window(window.window_number(), space);
            }
            window.show();
            let surface = Surface {
                window,
                frame,
                scale: g.scale,
                space_number: place.space_number,
                hidden: Some(Instant::now()),
                active: place.active,
                item: None,
            };
            self.surfaces.insert(place.key.clone(), surface);
        }
    }

    fn close_windows_without(&mut self, keep: impl Fn(&SurfaceKey, &Surface) -> bool) {
        let stale: Vec<_> =
            self.surfaces.iter().filter(|(key, surface)| !keep(key, surface)).map(|(key, _)| key.clone()).collect();
        for key in stale {
            self.remove_surface(&key);
        }
        self.prune_orphans();
    }

    /// A new window can be seen as soon as its wallpaper has something to show. Until then there is the picture of macOS
    /// and not a black one.
    pub(super) fn show_windows(&mut self) -> bool {
        let mut shown = false;
        let mut blank = Vec::new();
        for (key, surface) in &mut self.surfaces {
            let (Some(since), Some(item)) = (surface.hidden, surface.item) else { continue };
            let node = self.nodes.get(&item);
            if since.elapsed() >= COVER_LIMIT || node.is_some_and(|node| node.problem().is_some() || node.ready(key)) {
                surface.window.reveal();
                surface.hidden = None;
                shown = true;
            } else {
                blank.push(item);
            }
        }
        for item in blank {
            self.poll_cover(item);
        }
        shown
    }

    fn remove_surface(&mut self, key: &SurfaceKey) {
        let pending: Vec<_> =
            self.pending_starts.extract_if(.., |(pending, _)| pending == key).map(|(_, old)| old).collect();
        for old in pending {
            self.detach(old, key);
        }
        self.stop_waiting(key);
        self.finish_transition(key);
        let Some(surface) = self.surfaces.remove(key) else {
            return;
        };
        if let Some(item) = surface.item {
            self.detach(item, key);
        }
        surface.window.close();
    }

    fn attach(&mut self, item: ItemId, key: &SurfaceKey) {
        if let Some(node) = self.nodes.get_mut(&item)
            && let Some(surface) = self.surfaces.get(key)
        {
            node.attach(key, &surface.window);
        }
    }

    fn detach(&mut self, item: ItemId, key: &SurfaceKey) {
        if let Some(node) = self.nodes.get_mut(&item) {
            node.layers_mut().detach(key);
        }
        self.unload.detach_cover(item, key);
    }

    fn apply_assignments(&mut self, ready: &BTreeMap<SurfaceKey, ItemId>, animate: bool) {
        for (key, item) in ready {
            let Some(surface) = self.surfaces.get(key) else { continue };
            let (current, active) = (surface.item, surface.active);
            if current != Some(*item) {
                surface.window.set_tint(self.tint);
                let covered = self.take_waiting(key);
                self.finish_transition(key);
                if let Some(unseen) = current.filter(|_| covered.is_some()) {
                    self.detach(unseen, key);
                }
                match covered.or(current).filter(|old| old != item) {
                    // Nobody sees what happens on the other desktops.
                    Some(old) if animate && active => self.pending_starts.push((key.clone(), old)),
                    Some(old) => self.detach(old, key),
                    None => {}
                }
                if let Some(surface) = self.surfaces.get_mut(key) {
                    surface.item = Some(*item);
                }
            }
            if self.nodes.get(item).is_some_and(|node| node.layers().layer(key).is_none()) {
                self.attach(*item, key);
            }
        }
        self.prune_orphans();
    }

    fn prune_orphans(&mut self) {
        let orphans: Vec<ItemId> =
            self.nodes.iter().filter(|(_, node)| node.layers().is_empty()).map(|(item, _)| *item).collect();
        for item in orphans {
            if let Some(mut node) = self.nodes.remove(&item) {
                match &mut node {
                    Node::Video(video) => video.release(),
                    Node::Scene(scene) => scene.release(),
                    Node::Page(page) => page.close(),
                    _ => {}
                }
            }
            self.picture_sizes.remove(&item);
            self.unload.forget(item);
            self.wake.forget(item);
        }
    }

    pub(super) fn apply_frames(&self, library: &Library) {
        for (key, surface) in &self.surfaces {
            let Some(item) = surface.item else { continue };
            let Some(entry) = library.items.iter().find(|entry| entry.id == item) else {
                continue;
            };
            let Some(node) = self.nodes.get(&item) else {
                continue;
            };
            let placement = geometry::resolve(
                entry.mode,
                entry.geometry(),
                node.size(),
                Size::new(surface.frame.size.width, surface.frame.size.height),
            );
            let rect = placement.rect;
            let frame = CGRect::new(CGPoint::new(rect.x, rect.y), CGSize::new(rect.w, rect.h));
            node.layers().set_frame(key, frame, surface.scale);
            if let Node::Scene(scene) = node {
                scene.look(frame, surface.frame.size, surface.scale);
            }
        }
    }

    // Keep per-node playback, resume and idle accounting in a single pass so
    // the decoder-specific states are reconciled consistently.
    #[allow(clippy::too_many_lines)]
    fn update_playback(&mut self, library: &Library, playback: &Playback) {
        if self.staging_unsupported() {
            return;
        }
        let states: HashMap<SurfaceKey, bool> =
            self.surfaces.iter().map(|(key, surface)| (key.clone(), surface.active)).collect();
        let should = |key: &SurfaceKey| -> bool {
            let Some(active) = states.get(key) else {
                return false;
            };
            return should_play(playback.paused, playback.verdict.action, *active);
        };
        let mut playing_count = 0usize;
        let mut resumed: Vec<ItemId> = Vec::new();
        let mut idle: Vec<ItemId> = Vec::new();
        for (item, node) in &mut self.nodes {
            let playing = node.layers().keys().any(&should);
            // Video and Web startup can still be preparing their first frame.
            // GIF/Scene count only after their actual resume/start below.
            if playing && matches!(node, Node::Video(_) | Node::Page(_)) && node.problem().is_none() {
                playing_count += 1;
            }
            match node {
                Node::Video(video) => {
                    let (volume, speed, muted) = levels(library, playback, *item);
                    let was = video.is_playing();
                    if video.loaded() {
                        video.apply_playback(playing, muted, volume, speed);
                    }
                    if video.is_playing() {
                        if !was {
                            resumed.push(*item);
                        }
                    } else if video.loaded() {
                        idle.push(*item);
                    }
                }
                Node::Gif(gif) => {
                    let was = gif.playing;
                    gif.set_fps_limit(playback.gif_fps_limit);
                    if playing {
                        gif.resume();
                    } else {
                        gif.pause();
                    }
                    if gif.playing {
                        playing_count += 1;
                        if !was {
                            resumed.push(*item);
                        }
                    } else if playing && gif.is_static() && gif.problem().is_none() {
                        // A single-frame GIF stays static even on the active desktop.
                        resumed.push(*item);
                    } else if gif.problem().is_some() {
                        gif.release_frames();
                        idle.push(*item);
                    } else if gif.cached_bytes() > 0 {
                        idle.push(*item);
                    }
                }
                Node::Scene(scene) => {
                    let (volume, speed, muted) = levels(library, playback, *item);
                    let was = scene.is_playing();
                    let volume = if muted { 0.0 } else { volume };
                    scene.apply(Pace { playing, speed, volume, manner: playback.scenes });
                    if scene.is_playing() {
                        playing_count += 1;
                        if !was {
                            resumed.push(*item);
                        }
                    } else if scene.loaded() {
                        idle.push(*item);
                    }
                }
                Node::Page(page) => {
                    let (volume, _, muted) = levels(library, playback, *item);
                    let was = page.is_playing();
                    let volume = if muted { 0.0 } else { volume };
                    let here = page.layers.keys().find(|key| states.get(*key) == Some(&true)).cloned();
                    page.apply(self.mtm, Pace { playing, speed: 1.0, volume, manner: playback.scenes }, here);
                    if page.is_playing() {
                        if !was {
                            resumed.push(*item);
                        }
                    } else if page.loaded() {
                        idle.push(*item);
                    }
                }
                Node::Image(_) => {}
            }
        }
        let reloading: Vec<(ItemId, f64)> = self
            .unload
            .unloaded
            .iter()
            .filter(|(item, _)| self.nodes.get(item).is_some_and(|node| node.layers().keys().any(&should)))
            .map(|(item, unloaded)| (*item, unloaded.time))
            .collect();
        playing_count += reloading.len();
        for item in resumed {
            self.unload.cancel(item);
        }
        for item in idle {
            self.wake.cancel_check(item);
            self.unload.schedule(item, playback.stop_after);
        }
        for (item, time) in reloading {
            self.reload_video(item, time, library);
        }
        self.playing = playing_count;
        let answers = self.answering().next().is_some();
        if answers != self.watch.is_some() {
            self.watch = answers.then(Watch::start);
        }
        self.catch_clicks();
    }

    fn ensure_node(&mut self, item: ItemId, library: &Library) {
        if self.nodes.contains_key(&item) {
            return;
        }
        let max_px = self.shown_px(item).unwrap_or_else(|| self.display.max_px());
        if let Some(node) = self.build_node(item, library, max_px) {
            if matches!(node, Node::Image(_) | Node::Gif(_)) {
                self.picture_sizes.insert(item, max_px);
            }
            self.nodes.insert(item, node);
        }
    }

    /// Only actual decoder/reload/still opens need ownership checks;
    /// never stat the source as part of the frame/playback loop.
    fn media_source(&self, library: &Library, item: ItemId) -> Option<source::Source> {
        let entry = library.items.iter().find(|entry| entry.id == item)?;
        self.stills.source(entry, library.visibility(entry))
    }

    fn build_node(&self, item: ItemId, library: &Library, max_px: u32) -> Option<Node> {
        if self.staging_unsupported() {
            return None;
        }
        let entry = library.items.iter().find(|entry| entry.id == item)?;
        let source = self.media_source(library, item)?;
        let path = source.path_str()?;
        match entry.kind {
            ItemKind::Video => VideoNode::new(self.mtm, item, path).map(Node::Video),
            ItemKind::Gif => GifNode::new(item, path, usize::try_from(max_px).unwrap_or(0)).map(Node::Gif),
            ItemKind::Image => ImageNode::new(path, max_px).map(Node::Image),
            ItemKind::Scene | ItemKind::Web => {
                let mut canonical = entry.clone();
                path.clone_into(&mut canonical.path);
                if entry.kind == ItemKind::Scene {
                    Some(Node::Scene(Box::new(SceneNode::new(&canonical, self.scene_files.as_deref(), source))))
                } else {
                    Some(Node::Page(Box::new(PageNode::new(&canonical, source))))
                }
            }
        }
    }
}

fn contains_protected_material(library: &Library, mut retained: impl Iterator<Item = ItemId>) -> bool {
    retained.any(|id| library.items.iter().find(|item| item.id == id).is_none_or(|item| library.is_private(item)))
}

fn levels(library: &Library, playback: &Playback, item: ItemId) -> (f32, f32, bool) {
    let entry = library.items.iter().find(|entry| entry.id == item);
    let muted = playback.muted || playback.silenced == Some(item) || entry.is_none_or(|entry| entry.muted);
    return (entry.map_or(1.0, |entry| entry.volume), entry.map_or(1.0, |entry| entry.speed), muted);
}

pub fn should_play(user_paused: bool, action: rules::Action, on_active_space: bool) -> bool {
    return !user_paused && action.keeps_running() && on_active_space;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Item;

    #[test]
    fn should_play_requires_every_precondition() {
        use crate::rules::Action;
        assert!(should_play(false, Action::KeepRunning, true));
        assert!(!should_play(true, Action::KeepRunning, true));
        assert!(!should_play(false, Action::Pause, true));
        assert!(!should_play(false, Action::Stop, true));
        assert!(!should_play(false, Action::KeepRunning, false));
    }

    #[test]
    fn cached_protected_material_includes_outgoing_and_unknown_items() {
        let mut library = Library::default();
        let public = ItemId::new_v4();
        let hidden = ItemId::new_v4();
        let unknown = ItemId::new_v4();
        let vault = library.create_folder("Vault".into());
        library.set_folder_flags(vault, Some(true), None);
        for (id, folder) in [(public, None), (hidden, Some(vault))] {
            let item: Item = serde_json::from_value(serde_json::json!({
                "id": id, "kind": "image", "path": "/fixture.png", "title": "fixture",
                "added_at": "1970-01-01T00:00:00Z", "folder": folder
            }))
            .expect("fixture item");
            library.items.push(item);
        }
        assert!(!contains_protected_material(&library, std::iter::empty()));
        assert!(!contains_protected_material(&library, [public].into_iter()));
        assert!(contains_protected_material(&library, [public, hidden].into_iter()));
        assert!(contains_protected_material(&library, [public, unknown].into_iter()));
        library.items.retain(|item| item.id != hidden);
        assert!(contains_protected_material(&library, [public, hidden].into_iter()));
    }

    #[test]
    fn item_geometry_reads_mode_map() {
        let mut item = Item {
            id: ItemId::nil(),
            kind: ItemKind::Video,
            path: "/a.mp4".into(),
            storage: crate::model::MediaStorage::Managed,
            media_revision: None,
            availability: crate::model::Availability::Unknown,
            title: "a".into(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: proto::FillMode::Custom,
            modes: std::collections::BTreeMap::new(),
            volume: 1.0,
            speed: 1.0,
            muted: true,
            still_time: 0.0,
            optimized: false,
            width: 0,
            height: 0,
            duration: 0.0,
            fps: 0.0,
            codec: None,
            audio_codec: None,
            hdr: false,
            playable: true,
            needs_optimize: false,
            optimize_reason: None,
            hotkey: None,
            workshop: None,
            properties: std::collections::BTreeMap::new(),
        };
        assert_eq!(item.geometry(), proto::Geometry::default());
        item.modes.insert(proto::FillMode::Custom, proto::Geometry { x: 0.5, y: 0.0, zoom: 2.0 });
        assert_eq!(item.geometry(), proto::Geometry { x: 0.5, y: 0.0, zoom: 2.0 });
    }
}
