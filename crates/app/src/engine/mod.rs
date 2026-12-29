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
mod node;
mod occlusion;
mod report;
pub(crate) mod source;
mod static_baseline;
mod stills;
mod timed;
mod transitions;
mod unload;
mod wake;

use std::collections::HashMap;
use std::path::PathBuf;

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::engine::catcher::Catcher;
use crate::engine::desktop::{Desktop, Mode};
use crate::engine::display::Display;
use crate::engine::gif::GifNode;
use crate::engine::image::ImageNode;
use crate::engine::node::Node;
use crate::engine::occlusion::Occlusion;
use crate::engine::page::PageNode;
use crate::engine::scene::{Change, Manner, Pace, SceneNode};
use crate::engine::stills::Stills;
use crate::engine::timed::Scheduled;
use crate::engine::transitions::{ActiveTransition, Waiting};
use crate::engine::unload::Unload;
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
pub(crate) use static_baseline::{StaticBaselinePhase, StaticBaselineStatus};
pub(crate) use video::{VideoEndState, VideoEndWatch};

struct Surface {
    window: WallpaperWindow,
    spec: spaces::SurfaceSpec,
    frame: CGRect,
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

pub struct Engine {
    mtm: MainThreadMarker,
    effects: Effects,
    cgs: spaces::Cgs,
    topology: spaces::Topology,
    display: Display,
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
    ) -> Self {
        let effects = if crate::staging_active() { Effects::Staging } else { Effects::Native };
        Self::with_effects(mtm, paths, owner, effects)
    }

    /// The caller can construct this only after the staging bundle/fixture
    /// identity was validated. Even a direct call cannot load native effects.
    #[cfg(feature = "staging-support")]
    pub(crate) fn staging(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
        _profile: &crate::staging::VerifiedProfile,
    ) -> Self {
        Self::with_effects(mtm, paths, owner, Effects::Staging)
    }

    /// Reopened production reservation: do not resolve native adapters or
    /// recover/apply any desktop state before exact target verification.
    pub(crate) fn update_hold(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
    ) -> Self {
        Self::with_effects(mtm, paths, owner, Effects::UpdateHold)
    }

    pub(super) fn update_held(&self) -> bool {
        self.effects == Effects::UpdateHold
    }

    fn with_effects(
        mtm: MainThreadMarker,
        paths: &Paths,
        owner: Option<(std::sync::Arc<crate::control::ControlLock>, uuid::Uuid)>,
        effects: Effects,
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
            desktop.recover(mtm);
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

    pub fn sync(&mut self, library: &Library, playback: &Playback) {
        if self.staging_unsupported() {
            self.reveal = playback.reveal;
            self.unlocked = playback.unlocked;
            return;
        }
        self.refresh();
        let plan = spaces::plan(&self.topology);
        for action in spaces::diff(&self.existing(), &plan) {
            self.apply_action(action);
        }
        self.reposition();
        self.refresh_active();
        self.reapply(library, playback, None);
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
        self.reveal = playback.reveal;
        self.unlocked = playback.unlocked;
        if self.staging_unsupported() {
            return;
        }
        // In one piece: a new wallpaper that reached the screen before its transition would flash.
        layer::without_actions(|| {
            self.apply_assignments(library, transition.is_some() || !scoped.is_empty(), playback.reveal);
            self.apply_frames(library);
            self.begin_transitions(transition, scoped);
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
        return self.playing > 0;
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
            (!self.nodes.contains_key(&item) && self.surfaces.values().any(|surface| surface.item == Some(item)))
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
            if let Some(observed) = self.desktop.exact_readbacks(self.mtm) {
                self.stills.clear_known_legacy(ids, &observed)?;
            }
        }
        self.stills.prepare_privacy(ids)
    }

    pub fn storage_idle(&self) -> bool {
        !self.desktop.static_baseline_held() && self.stills.idle() && !still::scene_preview_busy()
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
        self.stop();
        self.finish_transitions_over(|_| true);
        for video in self.nodes.values_mut().filter_map(Node::video_mut) {
            video.release();
        }
        let keys: Vec<_> = self.surfaces.keys().cloned().collect();
        for key in keys {
            self.remove_surface(&key);
        }
        self.pending_starts.clear();
        self.prune_orphans();
        self.nodes.clear();
        self.unload.clear();
        self.wake.clear();
        self.occlusion.clear();
        self.catcher.take();
        self.watch.take();
        self.held = false;
        self.playing = 0;
    }

    pub fn stop(&mut self) {
        self.stills.cancel_scene_queue();
        for node in self.nodes.values_mut() {
            match node {
                Node::Scene(scene) => scene.release(),
                Node::Page(page) => page.close(),
                _ => {}
            }
        }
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
        return self.playing;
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
            self.forget(item);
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
        self.reapply(library, playback, None);
        let failed = self.problem(item).is_some() && self.begin_waiting(item);
        // An instant transition may have detached the old node after reapply counted it.
        if self.check_cover(item) || failed {
            self.refresh_playback(library, playback);
        }
        return true;
    }

    pub fn on_gif_tick(&mut self, item: ItemId, token: u64) {
        if let Some(gif) = self.nodes.get_mut(&item).and_then(Node::gif_mut) {
            gif.tick(token);
        }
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

    fn refresh(&mut self) {
        self.display = Display::main(self.mtm);
        self.topology = self.cgs.topology(&self.display.uuid);
    }

    fn reposition(&mut self) {
        let frame = self.display.frame;
        for surface in self.surfaces.values_mut() {
            if surface.frame != frame {
                surface.window.set_frame(frame);
                surface.frame = frame;
            }
        }
    }

    fn refresh_active(&mut self) {
        let active: Vec<(SurfaceKey, bool)> =
            self.surfaces.keys().map(|key| (key.clone(), self.topology.is_active(&key.space))).collect();
        for (key, is_active) in active {
            if let Some(surface) = self.surfaces.get_mut(&key) {
                surface.active = is_active;
            }
        }
    }

    fn existing(&self) -> Vec<spaces::Existing> {
        let mut existing = Vec::new();
        for surface in self.surfaces.values() {
            existing.push(spaces::Existing {
                key: surface.spec.key.clone(),
                space_id: surface.spec.space_id,
                can_join_all: surface.spec.can_join_all,
            });
        }
        return existing;
    }

    fn apply_action(&mut self, action: spaces::Action) {
        if self.staging_unsupported() {
            return;
        }
        match action {
            spaces::Action::Create(spec) => self.create_surface(spec),
            spaces::Action::Remove(key) => self.remove_surface(&key),
            spaces::Action::Repin(key, space_id) => {
                if let Some(surface) = self.surfaces.get_mut(&key) {
                    let number = surface.window.window_number();
                    if let Some(old) = surface.spec.space_id {
                        self.cgs.unpin_window(number, old);
                    }
                    if let Some(new) = space_id {
                        self.cgs.pin_window(number, new);
                    }
                    surface.spec.space_id = space_id;
                }
            }
        }
    }

    fn create_surface(&mut self, spec: spaces::SurfaceSpec) {
        if self.staging_unsupported() {
            return;
        }
        let frame = self.display.frame;
        let Some(window) = WallpaperWindow::create(self.mtm, frame, spec.can_join_all) else { return };
        if let Some(space_id) = spec.space_id {
            self.cgs.pin_window(window.window_number(), space_id);
        }
        let active = self.topology.is_active(&spec.key.space);
        self.surfaces.insert(spec.key.clone(), Surface { window, spec, frame, active, item: None });
    }

    fn remove_surface(&mut self, key: &SurfaceKey) {
        self.stop_waiting(key);
        self.finish_transition(key);
        let Some(surface) = self.surfaces.remove(key) else { return };
        if let Some(item) = surface.item {
            self.detach(item, key);
        }
        if let Some(space_id) = surface.spec.space_id {
            self.cgs.unpin_window(surface.window.window_number(), space_id);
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
    }

    fn apply_assignments(&mut self, library: &Library, animate: bool, reveal: bool) {
        let assignments: Vec<(SurfaceKey, Option<ItemId>)> = self
            .surfaces
            .keys()
            .map(|key| (key.clone(), library.effective_wallpaper(Some(&key.space), reveal, self.unlocked)))
            .collect();
        let mut attempted = std::collections::HashSet::new();
        for (key, item) in assignments {
            let current = self.surfaces.get(&key).and_then(|surface| surface.item);
            if current == item {
                if let Some(item) = item {
                    // A missing/corrupt source may have been restored; retry once per
                    // actual assignment refresh, never in the per-frame playback loop.
                    if attempted.insert(item) {
                        self.ensure_node(item, library);
                    }
                    if self.nodes.get(&item).is_some_and(|node| node.layers().layer(&key).is_none()) {
                        self.attach(item, &key);
                    }
                }
                continue;
            }
            if let Some(surface) = self.surfaces.get(&key) {
                surface.window.set_tint(if item.is_some() { self.tint } else { Tint::Original });
            }
            let covered = self.take_waiting(&key);
            self.finish_transition(&key);
            if let Some(unseen) = current.filter(|_| covered.is_some()) {
                self.detach(unseen, &key);
            }
            let old = covered.or(current).filter(|old| Some(*old) != item);
            if let Some(item) = item
                && attempted.insert(item)
            {
                self.ensure_node(item, library);
            }
            let keep_old = animate && old.is_some() && item.is_some_and(|item| self.nodes.contains_key(&item));
            if !keep_old {
                if let Some(old) = old {
                    self.detach(old, &key);
                }
                if let Some(surface) = self.surfaces.get_mut(&key) {
                    surface.item = None;
                }
            }
            if let Some(item) = item {
                if self.nodes.get(&item).is_some_and(|node| node.layers().layer(&key).is_none()) {
                    self.attach(item, &key);
                }
                if let Some(surface) = self.surfaces.get_mut(&key) {
                    surface.item = Some(item);
                }
                if let Some(old) = old
                    && keep_old
                {
                    self.pending_starts.push((key.clone(), old));
                }
            }
        }
        self.prune_orphans();
    }

    fn prune_orphans(&mut self) {
        let orphans: Vec<ItemId> =
            self.nodes.iter().filter(|(_, node)| node.layers().is_empty()).map(|(item, _)| *item).collect();
        for item in orphans {
            self.nodes.remove(&item);
            self.unload.forget(item);
            self.wake.forget(item);
        }
    }

    pub(super) fn apply_frames(&self, library: &Library) {
        for (key, surface) in &self.surfaces {
            let Some(item) = surface.item else { continue };
            let Some(entry) = library.items.iter().find(|entry| entry.id == item) else { continue };
            let Some(node) = self.nodes.get(&item) else { continue };
            let placement = geometry::resolve(
                entry.mode,
                entry.geometry(),
                node.size(),
                Size::new(surface.frame.size.width, surface.frame.size.height),
            );
            let rect = placement.rect;
            let frame = CGRect::new(CGPoint::new(rect.x, rect.y), CGSize::new(rect.w, rect.h));
            node.layers().set_frame(key, frame);
            if let Node::Scene(scene) = node {
                scene.look(frame, surface.frame.size, self.display.scale);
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
            let Some(active) = states.get(key) else { return false };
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
                    } else if playing {
                        // A single-frame GIF stays static even on the active desktop.
                        resumed.push(*item);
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
        if let Some(node) = self.build_node(item, library) {
            self.nodes.insert(item, node);
        }
    }

    /// Only actual decoder/reload/still opens need ownership checks;
    /// never stat the source as part of the frame/playback loop.
    fn media_source(&self, library: &Library, item: ItemId) -> Option<source::Source> {
        let entry = library.items.iter().find(|entry| entry.id == item)?;
        self.stills.source(entry, library.visibility(entry))
    }

    fn build_node(&self, item: ItemId, library: &Library) -> Option<Node> {
        if self.staging_unsupported() {
            return None;
        }
        let entry = library.items.iter().find(|entry| entry.id == item)?;
        let source = self.media_source(library, item)?;
        let path = source.path_str()?;
        let max_px = usize::try_from(self.display.max_px()).unwrap_or(0);
        match entry.kind {
            ItemKind::Video => VideoNode::new(self.mtm, item, path).map(Node::Video),
            ItemKind::Gif => GifNode::new(item, path, max_px).map(Node::Gif),
            ItemKind::Image => ImageNode::new(path, self.display.max_px()).map(Node::Image),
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
