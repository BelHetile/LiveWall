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
use crate::engine::multi_live::{LiveMode, MultiLive};
use crate::engine::node::Node;
use crate::engine::occlusion::Occlusion;
use crate::engine::page::PageNode;
use crate::engine::scene::{Change, Manner, Pace, SceneNode};
use crate::engine::scoped_live::{NativePolicy, Selection};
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
pub(crate) use multi_live::LiveTargetState;
use multi_live::LiveTargetStatus;
pub(crate) use static_baseline::{StaticBaselinePhase, StaticBaselineStatus};
pub(crate) use video::{VideoEndState, VideoEndWatch};

pub(crate) use scoped_live::LiveScope;

struct Surface {
    window: WallpaperWindow,
    spec: spaces::SurfaceSpec,
    frame: CGRect,
    scale: f64,
    presented: bool,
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
    native_recovery_pending: bool,
    artwork_limits: std::collections::BTreeMap<ItemId, u32>,
    legacy_current: Option<String>,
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
        let multi_live = MultiLive::for_profile(paths, !inert, shared);
        let desktop = if inert {
            Desktop::staging()
        } else {
            let api = crate::platform::desktop::DesktopApi::load();
            let mode = if topology.fallback || !api.per_space() { Mode::Screen } else { Mode::PerSpace };
            let mut desktop = Desktop::new(mode, owned_paths, private, artifacts.clone());
            // App publishes positively verified current policy/authority only
            // after startup. Load old records now; no setter until first fresh
            // eligible strict single-screen sync below.
            desktop.set_native_gate(None);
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
            multi_live,
            native_recovery_pending: !inert,
            artwork_limits: std::collections::BTreeMap::new(),
            legacy_current: None,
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

    /// A shared cache change is not permission to keep old live bindings or
    /// install a replacement. Retire our exact resources and require a new
    /// App observation/sync; no native capture/setter in this guard.
    pub(super) fn retire_if_live_authority_lost(&mut self) -> bool {
        if self.staging_unsupported()
            || self.multi_live.mode() == LiveMode::Unverified
            || self.multi_live.authority_current()
        {
            return false;
        }
        self.multi_live.mark_render_invalidation();
        self.invalidate_live_authority();
        true
    }

    pub(crate) fn set_tint(&mut self, tint: Tint) {
        self.retire_if_live_authority_lost();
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
        self.refresh_live_topology(library, false, NativePolicy::Ordinary);
        self.apply_reconciled(library, playback, None, &HashMap::new(), true, NativePolicy::Ordinary);
    }

    /// Drop the ordinary native route before changing a typed logical row.
    /// A failed persistence commit is not permission to re-enable a setter.
    pub(crate) fn suspend_native_for_typed_mutation(&mut self) {
        self.desktop.set_native_gate(None);
    }

    fn suspend_native_if_typed(&mut self, library: &Library, policy: NativePolicy) -> bool {
        let scopes = self.multi_live.candidates().map(multi_live::Candidate::scope).collect::<Option<Vec<_>>>();
        let permit = scopes.is_some_and(|scopes| policy.permits_ordinary(library, scopes))
            && self.multi_live.native_gate().is_none_or(|gate| gate.permits_ordinary_bindings(library, policy));
        if !permit {
            self.desktop.set_native_gate(None);
        }
        !permit
    }

    fn refresh_live_topology(&mut self, library: &Library, fresh: bool, policy: NativePolicy) {
        self.refresh();
        let legacy_changed = self.multi_live.refresh(self.mtm, &self.display, fresh);
        if !self.suspend_native_if_typed(library, policy) {
            self.desktop.set_native_gate(self.multi_live.native_gate());
        }
        if self.native_recovery_pending && !self.desktop.native_suspended() {
            self.native_recovery_pending = false;
            self.desktop.recover(self.mtm);
        }
        // Retire old generations (including inactive/reconfigured targets)
        // before any new window, layer or decoder can be installed.
        let retire: Vec<_> = self
            .surfaces
            .keys()
            .filter(|key| self.multi_live.retire_before_install(key, legacy_changed))
            .cloned()
            .collect();
        for key in retire {
            self.remove_surface(&key);
        }
        self.prune_orphans();
        self.legacy_current =
            if self.multi_live.legacy() { self.cgs.exact_current_user(&self.display.uuid) } else { None };
        if self.multi_live.legacy() {
            let has_public = LiveScope::legacy_public().select(library, false, false).item().is_some();
            let plan: Vec<_> = self
                .legacy_current
                .as_ref()
                .filter(|_| has_public)
                .map(|raw| spaces::SurfaceSpec { key: SurfaceKey::new(raw), space_id: None, can_join_all: false })
                .into_iter()
                .collect();
            let actions = spaces::diff(&self.existing(), &plan);
            let (retire, install): (Vec<_>, Vec<_>) =
                actions.into_iter().partition(|action| matches!(action, spaces::Action::Remove(_)));
            for action in retire {
                self.apply_action(action);
            }
            self.prune_orphans();
            for action in install {
                self.apply_action(action);
            }
            self.reposition();
        }
    }

    /// Physical lock/sleep/session discontinuity: remove new typed live
    /// contexts before a queued callback/reapply can touch them. The caller
    /// may reacquire only by fresh `sync` after the system is ready again.
    pub(crate) fn invalidate_live_authority(&mut self) {
        if self.staging_unsupported() {
            return;
        }
        self.desktop.set_native_gate(None);
        self.legacy_current = None;
        if !self.multi_live.invalidate() {
            return;
        }
        let keys: Vec<_> = self.surfaces.keys().cloned().collect();
        for key in keys {
            self.remove_surface(&key);
        }
        self.prune_orphans();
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
        self.reapply_live(library, playback, transition, scoped, NativePolicy::Ordinary);
    }

    /// Typed Apply/Reset alters only app-owned live surfaces. Neither the
    /// action nor its fresh observation/decoder bracket may recover, set,
    /// restore, or release an ordinary native-system wallpaper lease.
    pub(crate) fn reapply_typed(&mut self, library: &Library, playback: &Playback) {
        self.suspend_native_for_typed_mutation();
        self.reapply_live(library, playback, None, &HashMap::new(), NativePolicy::TypedMutation);
    }

    fn reapply_live(
        &mut self,
        library: &Library,
        playback: &Playback,
        transition: Option<&transition::ResolvedTransition>,
        scoped: &HashMap<String, transition::ResolvedTransition>,
        policy: NativePolicy,
    ) {
        self.retire_if_live_authority_lost();
        self.suspend_native_if_typed(library, policy);
        let legacy_change = self.multi_live.legacy()
            && LiveScope::legacy_public().select(library, false, false).item().is_some_and(|id| {
                self.surfaces.is_empty()
                    || self.surfaces.iter().any(|(key, surface)| {
                        surface.item != Some(id)
                            || self.nodes.get(&id).is_none_or(|node| node.layers().layer(key).is_none())
                    })
            });
        let install = !self.staging_unsupported()
            && (legacy_change
                || self.multi_live.candidates().any(|candidate| {
                    let key = candidate.key();
                    let selected = Self::scope_item(library, candidate, playback.reveal, playback.unlocked);
                    selected.is_some_and(|id| {
                        self.surfaces.get(&key).is_none_or(|surface| {
                            surface.item != Some(id)
                                || self.nodes.get(&id).is_none_or(|node| node.layers().layer(&key).is_none())
                        })
                    })
                }));
        if install {
            self.refresh_live_topology(library, true, policy);
        }
        self.apply_reconciled(library, playback, transition, scoped, install, policy);
    }

    fn apply_reconciled(
        &mut self,
        library: &Library,
        playback: &Playback,
        transition: Option<&transition::ResolvedTransition>,
        scoped: &HashMap<String, transition::ResolvedTransition>,
        install: bool,
        policy: NativePolicy,
    ) {
        self.reveal = playback.reveal;
        self.unlocked = playback.unlocked;
        if self.staging_unsupported() || self.retire_if_live_authority_lost() {
            return;
        }
        self.suspend_native_if_typed(library, policy);
        // In one piece: a new wallpaper that reached the screen before its transition would flash.
        layer::without_actions(|| {
            let multiple = self.multi_live.mode() == LiveMode::VerifiedMultiple;
            if multiple {
                self.finish_transitions_over(|_| true);
            }
            self.reconcile_live_windows(library, playback.reveal, install);
            self.refresh_artwork_demand(library, playback.reveal);
            self.apply_assignments(library, !multiple && (transition.is_some() || !scoped.is_empty()), playback.reveal);
            self.apply_frames(library);
            if multiple {
                self.begin_transitions(None, &HashMap::new());
            } else {
                self.begin_transitions(transition, scoped);
            }
            // New verified windows are ordered only after supported media
            // layers and their own geometry have been attached.
            if install && self.multi_live.legacy() && !self.surfaces.is_empty() {
                let mut valid = self.multi_live.revalidate_legacy_install(self.mtm, &self.display);
                valid &= self.multi_live.legacy()
                    && self.cgs.exact_current_user(&self.display.uuid) == self.legacy_current
                    && self.legacy_current.is_some();
                if !valid {
                    let keys: Vec<_> = self.surfaces.keys().cloned().collect();
                    for key in keys {
                        self.remove_surface(&key);
                    }
                    self.prune_orphans();
                }
            } else if install && !self.surfaces.is_empty() {
                // Decode/initial setup can be expensive. Re-bracket the exact
                // complete topology after it, retire any changed binding before
                // ordering the app-owned overlays, and do not install again
                // from this second snapshot or from a delayed callback.
                self.revalidate_render_bindings(library, policy);
            }
            self.present_live_windows();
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
        if !self.multi_live.authority_current() {
            return None;
        }
        let (key, _) = self.surfaces.iter().find(|(_, surface)| surface.active && surface.item == Some(item))?;
        let node = self.nodes.get(&item)?.video()?;
        if !node.shows_frame(key) {
            return None;
        }
        node.watch_end(token)
    }

    pub(crate) fn video_end_state(&self, watch: &video::VideoEndWatch) -> video::VideoEndState {
        if !self.multi_live.authority_current() {
            return video::VideoEndState::Invalid;
        }
        if !self.surfaces.values().any(|surface| surface.active && surface.item == Some(watch.item)) {
            return video::VideoEndState::Invalid;
        }
        self.nodes
            .get(&watch.item)
            .and_then(Node::video)
            .map_or(video::VideoEndState::Invalid, |node| node.end_state(watch))
    }

    pub fn any_playing(&self) -> bool {
        self.playing > 0 && self.multi_live.authority_current()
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
        self.retire_if_live_authority_lost();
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
        self.legacy_current = None;
        self.artwork_limits.clear();
        self.multi_live.invalidate();
    }

    pub fn set_property(&mut self, item: ItemId, name: &str, value: &serde_json::Value) {
        if self.retire_if_live_authority_lost() {
            return;
        }
        match self.nodes.get_mut(&item) {
            Some(Node::Scene(scene)) => scene.set_property(name, value),
            Some(Node::Page(page)) => page.set_property(name, value),
            _ => {}
        }
    }

    pub fn on_changed(&mut self, item: ItemId) -> Change {
        if self.retire_if_live_authority_lost() {
            return Change::Failed;
        }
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

    pub fn on_page_tick(&mut self, item: ItemId, token: u64) -> bool {
        if self.retire_if_live_authority_lost() {
            return true;
        }
        if let Some(page) = self.nodes.get_mut(&item).and_then(Node::page_mut) {
            page.tick(token);
        }
        false
    }

    // What is on the screen now and answers to the mouse.
    fn answering(&self) -> impl Iterator<Item = &Node> {
        let shown = self.surfaces.values().filter(|surface| surface.active).filter_map(|surface| surface.item);
        return shown.filter_map(|item| self.nodes.get(&item)).filter(|node| node.answers());
    }

    fn catch_clicks(&mut self) {
        if self.retire_if_live_authority_lost() || self.staging_unsupported() {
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
        if self.retire_if_live_authority_lost() || self.staging_unsupported() {
            return;
        }
        self.held = down;
        self.answering().for_each(|node| node.press(down));
        if !down {
            self.catch_clicks();
        }
    }

    pub fn playing_count(&self) -> usize {
        if self.multi_live.authority_current() { self.playing } else { 0 }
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
        if self.retire_if_live_authority_lost() {
            return true;
        }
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
        if self.retire_if_live_authority_lost() {
            return true;
        }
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
            surface.scale = self.display.scale;
        }
    }

    /// Current qualified active media demand only, deduplicated and bounded
    /// by live surfaces. Outgoing transition/cover nodes and disconnected or
    /// superseded contexts never enter this internal reference check set.
    pub(crate) fn live_items(&self) -> impl Iterator<Item = ItemId> + '_ {
        let mut seen = std::collections::HashSet::new();
        let current = self.multi_live.authority_current();
        self.surfaces
            .iter()
            .filter(move |(key, surface)| {
                current
                    && surface.active
                    && if key.live.is_some() {
                        self.multi_live.candidate(key).is_some()
                    } else {
                        self.multi_live.legacy() && self.legacy_current.as_ref() == Some(&key.space)
                    }
            })
            .filter_map(|(_, surface)| surface.item)
            .filter(move |id| seen.insert(*id))
    }

    /// Redact aggregate playback diagnostics while sealed if any retained
    /// surface or node may contain protected material, even an outgoing or
    /// now-unqualified context. A deleted/unknown item is not proof of public
    /// content. This lookup uses cached IDs only, without querying macOS.
    pub(crate) fn has_protected_live_material(&self, library: &Library) -> bool {
        let retained = self
            .surfaces
            .values()
            .filter_map(|surface| surface.item)
            .chain(self.nodes.keys().copied())
            .chain(self.pending_starts.iter().map(|(_, old)| *old));
        contains_protected_material(library, retained)
    }

    pub(crate) fn primary_live_scope(&self) -> Option<LiveScope> {
        if !self.multi_live.authority_current() {
            return None;
        }
        if self.multi_live.legacy() {
            return self.legacy_current.as_ref().map(|_| LiveScope::legacy_public());
        }
        self.multi_live.candidates().find(|candidate| candidate.primary)?.scope()
    }

    pub(crate) fn active_live_scopes(&self) -> Vec<LiveScope> {
        if !self.multi_live.authority_current() {
            return Vec::new();
        }
        if self.multi_live.legacy() {
            return self.legacy_current.as_ref().map(|_| LiveScope::legacy_public()).into_iter().collect();
        }
        self.multi_live.candidates().filter_map(multi_live::Candidate::scope).collect()
    }

    pub(crate) fn typed_reference_items(&self, library: &Library) -> Vec<ItemId> {
        let mut seen = std::collections::HashSet::new();
        self.active_live_scopes()
            .iter()
            .filter_map(|scope| scope.typed_reference_item(library))
            .filter(|id| seen.insert(*id))
            .collect()
    }

    /// Exactly the same renderer policy as the actual qualified primary
    /// surface, rather than a legacy raw selection that may not be showing.
    pub(crate) fn primary_live_desired(&self, library: &Library, reveal: bool, unlocked: bool) -> Option<ItemId> {
        self.primary_live_scope()?.select(library, reveal, unlocked).item()
    }

    pub(crate) fn primary_live_attached(&self, item: ItemId) -> bool {
        if !self.multi_live.authority_current() {
            return false;
        }
        self.surfaces.iter().any(|(key, surface)| {
            let primary = if key.live.is_none() {
                self.multi_live.legacy() && self.legacy_current.as_ref() == Some(&key.space)
            } else {
                self.multi_live.candidate(key).is_some_and(|candidate| candidate.primary)
            };
            primary
                && surface.active
                && surface.presented
                && surface.item == Some(item)
                && self.nodes.get(&item).is_some_and(|node| {
                    node.layers().layer(key).is_some() && node.problem().is_none() && node.ready(key)
                })
        })
    }

    pub(crate) fn live_render_revision(&self) -> Option<crate::platform::multi_display::TopologyRevision> {
        if !self.multi_live.authority_current() {
            return None;
        }
        self.multi_live.inventory().and_then(|capture| capture.revision)
    }

    pub(crate) fn live_display_reports(&self) -> Vec<LiveTargetStatus> {
        let Some(revision) = self.live_render_revision() else {
            return Vec::new();
        };
        self.multi_live
            .candidates()
            .filter_map(|candidate| {
                let scope = candidate.scope()?;
                let key = candidate.key();
                let requested = self.multi_live.demand(candidate);
                let state = match requested {
                    LiveTargetState::Waiting => {
                        let surface = self.surfaces.get(&key);
                        match surface.and_then(|surface| {
                            surface.item.and_then(|id| self.nodes.get(&id)).map(|node| (surface, node))
                        }) {
                            Some((surface, node))
                                if surface.presented
                                    && node.layers().layer(&key).is_some()
                                    && node.problem().is_none()
                                    && node.ready(&key) =>
                            {
                                LiveTargetState::Attached
                            }
                            Some((surface, node))
                                if surface.presented
                                    && node.layers().layer(&key).is_some()
                                    && node.problem().is_none() =>
                            {
                                LiveTargetState::Waiting
                            }
                            _ => LiveTargetState::Unavailable,
                        }
                    }
                    other => other,
                };
                Some(LiveTargetStatus {
                    display: candidate.instance.spec.key.display.as_str().to_owned(),
                    space: scope.raw_space().map(str::to_owned),
                    primary: candidate.primary,
                    scope,
                    state,
                    revision,
                })
            })
            .collect()
    }

    fn live_assignment(&self, library: &Library, key: &SurfaceKey, reveal: bool) -> Option<ItemId> {
        let scope =
            if key.live.is_none() { LiveScope::legacy_public() } else { self.multi_live.candidate(key)?.scope()? };
        scope.select(library, reveal, self.unlocked).item()
    }

    fn scope_item(
        library: &Library,
        candidate: &multi_live::Candidate,
        reveal: bool,
        unlocked: bool,
    ) -> Option<ItemId> {
        candidate.scope()?.select(library, reveal, unlocked).item()
    }

    fn refresh_artwork_demand(&mut self, library: &Library, reveal: bool) {
        let next = if self.multi_live.mode() == LiveMode::VerifiedMultiple {
            multi_live::artwork_demand(self.multi_live.candidates().filter_map(|candidate| {
                let item = Self::scope_item(library, candidate, reveal, self.unlocked)?;
                let entry = library.items.iter().find(|entry| entry.id == item)?;
                if !matches!(entry.kind, ItemKind::Image | ItemKind::Gif) {
                    return None;
                }
                let geometry = candidate.instance.spec.geometry;
                Some((item, geometry.width.max(geometry.height) * geometry.scale))
            }))
        } else {
            std::collections::BTreeMap::new()
        };
        let rebuild: Vec<_> = self
            .nodes
            .keys()
            .filter(|id| {
                self.artwork_limits.get(*id) != next.get(*id)
                    && library
                        .items
                        .iter()
                        .any(|item| item.id == **id && matches!(item.kind, ItemKind::Image | ItemKind::Gif))
            })
            .copied()
            .collect();
        for item in rebuild {
            self.forget(item);
        }
        self.artwork_limits = next;
    }

    fn reconcile_live_windows(&mut self, library: &Library, reveal: bool, install: bool) {
        if self.multi_live.legacy() {
            return;
        }
        let mut selected = Vec::new();
        let mut demand = std::collections::BTreeMap::new();
        for candidate in self.multi_live.candidates() {
            let key = candidate.key();
            let state = match candidate.scope().map(|scope| scope.select(library, reveal, self.unlocked)) {
                Some(Selection::Item(_)) => {
                    selected.push((key, candidate.clone()));
                    LiveTargetState::Waiting
                }
                Some(Selection::UnsupportedAssignment) => LiveTargetState::UnsupportedAssignment,
                Some(Selection::UnsupportedMaterial) => LiveTargetState::UnsupportedMaterial,
                Some(Selection::Empty) => LiveTargetState::Empty,
                Some(Selection::Unavailable) | None => LiveTargetState::Unavailable,
            };
            demand.insert(candidate.instance.spec.key.clone(), state);
        }
        self.multi_live.set_demand(demand);
        let retire: Vec<_> = self
            .surfaces
            .keys()
            .filter(|key| !selected.iter().any(|(selected, _)| selected == *key))
            .cloned()
            .collect();
        for key in retire {
            self.remove_surface(&key);
        }
        self.prune_orphans();
        if !install {
            return;
        }
        for (key, candidate) in selected {
            if self.surfaces.contains_key(&key) || !self.multi_live.can_install(&key, install) {
                continue;
            }
            // Current-only overlay: no private pin or CanJoinAllSpaces.
            // Actual physical window frame and active screen are verified
            // before retaining it. This is not a native Space pin proof.
            let observed = &candidate.instance.spec;
            let g = observed.geometry;
            let frame = CGRect::new(CGPoint::new(g.x, g.y), CGSize::new(g.width, g.height));
            let spec = spaces::SurfaceSpec { key: key.clone(), space_id: None, can_join_all: false };
            let Some(window) = WallpaperWindow::create(self.mtm, frame, false) else {
                continue;
            };
            self.surfaces.insert(
                key,
                Surface { window, spec, frame, scale: g.scale, presented: false, active: true, item: None },
            );
        }
    }

    fn revalidate_render_bindings(&mut self, library: &Library, policy: NativePolicy) {
        self.refresh();
        self.multi_live.refresh(self.mtm, &self.display, true);
        if !self.suspend_native_if_typed(library, policy) {
            self.desktop.set_native_gate(self.multi_live.native_gate());
        }
        let retired: Vec<_> =
            self.surfaces.keys().filter(|key| self.multi_live.candidate(key).is_none()).cloned().collect();
        for key in retired {
            self.remove_surface(&key);
        }
        self.prune_orphans();
    }

    fn present_live_windows(&mut self) {
        if self.retire_if_live_authority_lost() {
            return;
        }
        let mut failed = Vec::new();
        for (key, surface) in &mut self.surfaces {
            let attached = surface.item.and_then(|id| self.nodes.get(&id)).is_some_and(|node| {
                node.layers().layer(key).is_some() && (surface.presented || node.problem().is_none())
            });
            if !attached {
                failed.push(key.clone());
                continue;
            }
            let (id, physical) = if self.multi_live.legacy() && key.live.is_none() {
                (self.display.id, self.display.uuid.as_str())
            } else if let Some(candidate) = self.multi_live.candidate(key) {
                let observed = &candidate.instance.spec;
                (observed.display_number, observed.key.display.as_str())
            } else {
                failed.push(key.clone());
                continue;
            };
            if !surface.window.matches_display(self.mtm, id, physical, surface.frame, surface.scale) {
                failed.push(key.clone());
                continue;
            }
            if !surface.presented {
                surface.window.show();
                surface.presented = true;
            }
            if !surface.window.is_on_active_space()
                || !surface.window.matches_display(self.mtm, id, physical, surface.frame, surface.scale)
            {
                failed.push(key.clone());
            }
        }
        for key in failed {
            self.remove_surface(&key);
        }
        self.prune_orphans();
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
            spaces::Action::Repin(key, old_policy) => {
                tracing::debug!(had_pin = old_policy.is_some(), "retiring an obsolete live window binding");
                self.remove_surface(&key);
            }
        }
    }

    fn create_surface(&mut self, spec: spaces::SurfaceSpec) {
        if self.staging_unsupported() {
            return;
        }
        let frame = self.display.frame;
        let Some(window) = WallpaperWindow::create(self.mtm, frame, spec.can_join_all) else {
            return;
        };
        let active = self.legacy_current.as_ref() == Some(&spec.key.space);
        self.surfaces.insert(
            spec.key.clone(),
            Surface { window, spec, frame, scale: self.display.scale, presented: false, active, item: None },
        );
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
        // Close only our exact old owned window, never address a potentially
        // recycled numeric Space during retirement.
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

    fn apply_assignments(&mut self, library: &Library, animate: bool, reveal: bool) {
        let assignments: Vec<(SurfaceKey, Option<ItemId>)> =
            self.surfaces.keys().map(|key| (key.clone(), self.live_assignment(library, key, reveal))).collect();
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
            if let Some(mut node) = self.nodes.remove(&item) {
                match &mut node {
                    Node::Video(video) => video.release(),
                    Node::Scene(scene) => scene.release(),
                    Node::Page(page) => page.close(),
                    _ => {}
                }
            }
            self.unload.forget(item);
            self.wake.forget(item);
        }
    }

    pub(super) fn apply_frames(&self, library: &Library) {
        if !self.multi_live.authority_current() {
            return;
        }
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
        if self.retire_if_live_authority_lost() || self.staging_unsupported() {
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
        let shared_px = self.artwork_limits.get(&item).copied();
        let bounded = self.multi_live.mode() == LiveMode::VerifiedMultiple;
        let max_px = usize::try_from(shared_px.unwrap_or(self.display.max_px())).unwrap_or(0);
        match entry.kind {
            ItemKind::Video => VideoNode::new(self.mtm, item, path).map(Node::Video),
            ItemKind::Gif if bounded => {
                GifNode::new_bounded(item, path, usize::try_from(shared_px?).ok()?, multi_live::MULTI_GIF_BUDGET)
                    .map(Node::Gif)
            }
            ItemKind::Gif => GifNode::new(item, path, max_px).map(Node::Gif),
            ItemKind::Image if bounded => {
                ImageNode::new_limited(path, shared_px?, multi_live::MULTI_ITEM_BUDGET).map(Node::Image)
            }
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
