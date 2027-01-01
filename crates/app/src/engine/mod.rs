pub mod desktop;
pub mod gif;
pub mod image;
pub mod page;
pub mod scene;
pub mod still;
pub mod transition;
pub mod video;
pub mod window;

mod audio;
pub mod display;
mod layer;
mod media;
mod node;
mod occlusion;
mod report;
mod stills;
mod transitions;
mod unload;
mod wake;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::scene::GpuContext;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_quartz_core::CALayer;

use crate::engine::desktop::{Desktop, Mode};
use crate::engine::display::Display;
use crate::engine::gif::GifNode;
use crate::engine::image::ImageNode;
use crate::engine::node::Node;
use crate::engine::occlusion::Occlusion;
use crate::engine::page::{PageEvent, PageNode};
use crate::engine::scene::SceneUiState;
use crate::engine::stills::Stills;
use crate::engine::transitions::ActiveTransition;
use crate::engine::unload::Unload;
use crate::engine::video::VideoNode;
use crate::engine::wake::Wake;
use crate::engine::window::WallpaperWindow;
use crate::geometry::{self, Size};
use crate::i18n;
use crate::media::orient::upright_image;
use crate::model::{ItemId, ItemKind, Library};
use crate::paths::{DirKind, Paths, Visibility};
use crate::platform::pointer::{PointerEvent, PointerKind, PointerMonitor};
use crate::platform::spaces::{self, SurfaceKey};
use crate::rules;

struct Surface {
    window: WallpaperWindow,
    spec: spaces::SurfaceSpec,
    frame: CGRect,
    active: bool,
    item: Option<ItemId>,
}

pub(super) struct DeferredStart {
    pub old: ItemId,
    pub spec: Option<transition::ResolvedTransition>,
    pub pending_spec: bool,
}

pub struct Engine {
    mtm: MainThreadMarker,
    cgs: spaces::Cgs,
    topology: spaces::Topology,
    display: Display,
    surfaces: HashMap<SurfaceKey, Surface>,
    nodes: HashMap<ItemId, Node>,
    desktop: Desktop,
    stills: Stills,
    unload: Unload,
    pending_starts: Vec<(SurfaceKey, ItemId)>,
    transitions: HashMap<SurfaceKey, ActiveTransition>,
    playing: usize,
    occlusion: Occlusion,
    wake: Wake,
    reveal: bool,
    page_fps: u32,
    page_muted: bool,
    page_silenced: Option<ItemId>,
    gpu: Option<Arc<GpuContext>>,
    scene_states: HashMap<ItemId, SceneUiState>,
    scene_assets: Option<PathBuf>,
    scene_language: &'static str,
    deferred: HashMap<SurfaceKey, DeferredStart>,
    retired_layers: HashMap<SurfaceKey, Retained<CALayer>>,
    scene_unloads: HashMap<ItemId, u64>,
    scene_pending_reloads: HashSet<ItemId>,
    pointer: Option<PointerMonitor>,
}

#[derive(Default, Clone, Copy)]
pub struct PageUpdate {
    pub still: bool,
    pub playing: bool,
}

#[allow(clippy::struct_excessive_bools)]
pub struct Playback {
    pub paused: bool,
    pub muted: bool,
    pub stop_after: u32,
    pub verdict: rules::Verdict,
    pub reveal: bool,
    pub silenced: Option<ItemId>,
    pub fps: u32,
    pub scene_assets: Option<PathBuf>,
}

impl Engine {
    pub fn new(mtm: MainThreadMarker, paths: &Paths) -> Self {
        let cgs = spaces::Cgs::load();
        let display = Display::main(mtm);
        let topology = cgs.topology(&display.uuid);
        let api = crate::platform::desktop::DesktopApi::load();
        let mode = if topology.fallback || !api.per_space() {
            Mode::Screen
        } else {
            Mode::PerSpace
        };
        let owned = vec![
            paths.dir_for(DirKind::Stills, Visibility::Public),
            paths.dir_for(DirKind::Stills, Visibility::Private),
            paths.dir_for(DirKind::Wallpapers, Visibility::Public),
            paths.dir_for(DirKind::Wallpapers, Visibility::Private),
        ];
        let mut desktop = Desktop::new(paths.swap_state_file(), mode, owned);
        if !crate::dev::isolated() {
            desktop.recover(mtm);
        }
        ::scene::use_shader_cache(paths.scene_shader_cache());
        return Self {
            mtm,
            cgs,
            topology,
            display,
            surfaces: HashMap::new(),
            nodes: HashMap::new(),
            desktop,
            stills: Stills::new(paths),
            unload: Unload::default(),
            pending_starts: Vec::new(),
            transitions: HashMap::new(),
            playing: 0,
            occlusion: Occlusion::default(),
            wake: Wake::default(),
            reveal: true,
            page_fps: 30,
            page_muted: false,
            page_silenced: None,
            gpu: None,
            scene_states: HashMap::new(),
            scene_assets: None,
            scene_language: i18n::we_language(),
            deferred: HashMap::new(),
            retired_layers: HashMap::new(),
            scene_unloads: HashMap::new(),
            scene_pending_reloads: HashSet::new(),
            pointer: None,
        };
    }

    pub fn sync(&mut self, library: &Library, playback: &Playback) {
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
        self.reveal = playback.reveal;
        let assets_changed = self.scene_assets != playback.scene_assets;
        let existing_scenes: Vec<ItemId> = if assets_changed {
            self.nodes
                .iter()
                .filter(|(_, node)| node.scene().is_some())
                .map(|(item, _)| *item)
                .collect()
        } else {
            Vec::new()
        };
        self.scene_assets.clone_from(&playback.scene_assets);
        self.apply_assignments(library, transition.is_some(), playback.reveal);
        self.apply_frames(library);
        self.begin_transitions(transition);
        self.update_playback(library, playback);
        for item in existing_scenes {
            if self
                .nodes
                .get(&item)
                .is_some_and(|node| node.scene().is_some())
            {
                self.rehome(item, library);
            }
        }
    }

    pub fn hide_private(&mut self, library: &Library, playback: &Playback) {
        if !playback.reveal {
            self.finish_transitions_matching(|active| library.is_private_id(active.old));
        }
        self.reapply(library, playback, None);
    }

    pub fn refresh_playback(&mut self, library: &Library, playback: &Playback) {
        self.update_playback(library, playback);
    }

    pub fn any_playing(&self) -> bool {
        return self.playing > 0;
    }

    pub fn unloaded(&self, item: ItemId) -> bool {
        return self.unload.unloaded.contains_key(&item);
    }

    pub fn playing_count(&self) -> usize {
        return self.playing;
    }

    pub fn forget(&mut self, item: ItemId) {
        self.finish_transitions_matching(|active| active.old == item);
        self.deferred.retain(|_, entry| entry.old != item);
        self.scene_states.remove(&item);
        self.scene_unloads.remove(&item);
        self.scene_pending_reloads.remove(&item);
        for surface in self.surfaces.values_mut() {
            if surface.item == Some(item) {
                surface.item = None;
            }
        }
        if let Some(node) = self.nodes.get_mut(&item) {
            node.layers_mut().clear();
        }
        self.prune_orphans();
    }

    pub fn on_video_loaded(&mut self, item: ItemId, library: &Library, playback: &Playback) {
        if let Some(video) = self.nodes.get_mut(&item).and_then(Node::video_mut) {
            video.on_loaded(self.mtm);
        }
        self.reapply(library, playback, None);
        self.check_cover(item);
    }

    pub fn on_gif_tick(&mut self, item: ItemId) {
        if let Some(gif) = self.nodes.get_mut(&item).and_then(Node::gif_mut) {
            gif.tick();
        }
    }

    pub fn spaces(&self) -> &spaces::Topology {
        return &self.topology;
    }

    pub fn separate_spaces(&self) -> bool {
        return NSScreen::screensHaveSeparateSpaces(self.mtm);
    }

    pub fn display(&self) -> &Display {
        return &self.display;
    }

    pub fn usable_frame(&self) -> CGRect {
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
        let active: Vec<(SurfaceKey, bool)> = self
            .surfaces
            .keys()
            .map(|key| (key.clone(), self.topology.is_active(&key.space)))
            .collect();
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
        if crate::dev::isolated() {
            return;
        }
        let frame = self.display.frame;
        let window = WallpaperWindow::create(self.mtm, frame, spec.can_join_all);
        if let Some(space_id) = spec.space_id {
            self.cgs.pin_window(window.window_number(), space_id);
        }
        let active = self.topology.is_active(&spec.key.space);
        self.surfaces.insert(
            spec.key.clone(),
            Surface {
                window,
                spec,
                frame,
                active,
                item: None,
            },
        );
    }

    fn remove_surface(&mut self, key: &SurfaceKey) {
        self.finish_transition(key);
        if let Some(entry) = self.deferred.remove(key) {
            self.detach(entry.old, key);
        }
        self.remove_retired(key);
        let Some(surface) = self.surfaces.remove(key) else {
            return;
        };
        if let Some(item) = surface.item {
            self.detach(item, key);
        }
        if let Some(space_id) = surface.spec.space_id {
            self.cgs
                .unpin_window(surface.window.window_number(), space_id);
        }
        surface.window.close();
    }

    fn attach(&mut self, item: ItemId, key: &SurfaceKey) {
        if let Some(node) = self.nodes.get_mut(&item)
            && let Some(surface) = self.surfaces.get(key)
        {
            node.attach(key, surface.window.root());
            if surface.active
                && let Some(page) = node.page_mut()
            {
                page.set_live(key);
            }
        }
    }

    fn detach(&mut self, item: ItemId, key: &SurfaceKey) {
        if let Some(node) = self.nodes.get_mut(&item) {
            if let Some(scene) = node.scene_mut() {
                scene.detach(key);
            }
            node.layers_mut().detach(key);
            if let Some(page) = node.page_mut() {
                page.forget_key(key);
            }
        }
    }

    fn apply_assignments(&mut self, library: &Library, animate: bool, reveal: bool) {
        let assignments: Vec<(SurfaceKey, Option<ItemId>)> = self
            .surfaces
            .keys()
            .map(|key| {
                (
                    key.clone(),
                    library.playable_item(library.resolve(Some(&key.space), reveal)),
                )
            })
            .collect();
        for (key, item) in assignments {
            let current = self.surfaces.get(&key).and_then(|surface| surface.item);
            if current == item {
                continue;
            }
            self.finish_transition(&key);
            let previous = self.deferred.remove(&key);
            let (old, hidden_current) = match previous {
                Some(entry) => (Some(entry.old), current),
                None => (current, None),
            };
            if let Some(hidden) = hidden_current
                && Some(hidden) != item
            {
                self.detach(hidden, &key);
            }
            let old = old.filter(|old| {
                if reveal || !library.is_private_id(*old) {
                    return true;
                }
                self.detach(*old, &key);
                return false;
            });
            let old = old.filter(|old| Some(*old) != item);
            if let Some(surface) = self.surfaces.get_mut(&key) {
                surface.item = None;
            }
            let Some(item) = item else {
                if let Some(old) = old {
                    self.detach(old, &key);
                }
                continue;
            };
            self.ensure_node(item, library);
            self.attach(item, &key);
            if let Some(surface) = self.surfaces.get_mut(&key) {
                surface.item = Some(item);
            }
            let waits_for_frame = self
                .nodes
                .get(&item)
                .and_then(Node::scene)
                .is_some_and(|scene| !scene.has_poster(&key));
            if let Some(old) = old {
                if waits_for_frame {
                    self.deferred.insert(
                        key.clone(),
                        DeferredStart {
                            old,
                            spec: None,
                            pending_spec: true,
                        },
                    );
                } else if animate {
                    self.pending_starts.push((key.clone(), old));
                } else {
                    self.detach(old, &key);
                }
            }
        }
        self.prune_orphans();
    }

    fn prune_orphans(&mut self) {
        let orphans: Vec<ItemId> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.layers().is_empty())
            .map(|(item, _)| *item)
            .collect();
        for item in orphans {
            self.nodes.remove(&item);
            self.unload.forget(item);
            self.wake.forget(item);
            self.scene_unloads.remove(&item);
        }
        self.release_gpu_if_idle();
    }

    pub(super) fn apply_frames(&mut self, library: &Library) {
        let scale = self.display.scale;
        for (key, surface) in &self.surfaces {
            let Some(item) = surface.item else { continue };
            let Some(entry) = library.item(item) else {
                continue;
            };
            let Some(node) = self.nodes.get_mut(&item) else {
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
            if let Some(scene) = node.scene_mut() {
                scene.set_scale(scale);
            }
            node.set_frame(key, frame);
        }
    }

    fn update_playback(&mut self, library: &Library, playback: &Playback) {
        let assets_changed = self.scene_assets != playback.scene_assets;
        if assets_changed {
            self.scene_assets.clone_from(&playback.scene_assets);
        }
        let language = i18n::we_language();
        self.scene_language = language;
        self.stills
            .configure_scene(self.scene_assets.clone(), self.display_px());
        let display_hz = self.display.max_hz;
        let states: HashMap<SurfaceKey, bool> = self
            .surfaces
            .iter()
            .map(|(key, surface)| (key.clone(), surface.active))
            .collect();
        let should = |key: &SurfaceKey| -> bool {
            let Some(active) = states.get(key) else {
                return false;
            };
            return should_play(playback.paused, playback.verdict.action, *active);
        };
        self.page_fps = playback.fps;
        self.page_muted = playback.muted;
        self.page_silenced = playback.silenced;
        let mut playing_count = 0usize;
        let mut resumed: Vec<ItemId> = Vec::new();
        let mut idle: Vec<ItemId> = Vec::new();
        for (item, node) in &mut self.nodes {
            let playing = node.layers().keys().any(&should);
            if playing && !matches!(node, Node::Image(_)) {
                playing_count += 1;
            }
            match node {
                Node::Video(video) => {
                    let entry = library.item(video.item);
                    let volume = entry.map_or(1.0_f32, |entry| entry.volume);
                    let speed = entry.map_or(1.0_f32, |entry| entry.speed);
                    let muted = playback.muted
                        || playback.silenced == Some(video.item)
                        || entry.is_none_or(|entry| entry.muted);
                    let was = video.is_playing();
                    if video.loaded {
                        video.apply_playback(playing, muted, volume, speed);
                    }
                    if video.is_playing() {
                        if !was {
                            resumed.push(*item);
                        }
                    } else {
                        idle.push(*item);
                    }
                }
                Node::Gif(gif) => {
                    let was = gif.playing;
                    if playing {
                        gif.resume();
                    } else {
                        gif.pause();
                    }
                    if gif.playing {
                        if !was {
                            resumed.push(*item);
                        }
                    } else if gif.cached_bytes() > 0 {
                        idle.push(*item);
                    }
                }
                Node::Page(page) => {
                    let active = states.iter().find(|(key, active)| {
                        **active && page.layers.keys().any(|own| own == *key)
                    });
                    if let Some((key, _)) = active {
                        page.set_live(key);
                    }
                    let entry = library.item(*item);
                    let volume = entry.map_or(1.0_f32, |entry| entry.volume);
                    let muted = playback.muted
                        || playback.silenced == Some(*item)
                        || entry.is_none_or(|entry| entry.muted);
                    let was = page.is_playing();
                    page.apply_playback(playing, muted, volume, playback.fps);
                    if page.is_playing() {
                        if !was {
                            resumed.push(*item);
                        }
                    } else {
                        idle.push(*item);
                    }
                }
                Node::Scene(scene) => {
                    let visible = scene
                        .layers
                        .keys()
                        .filter(|key| states.get(key).copied().unwrap_or(false))
                        .cloned()
                        .collect();
                    scene.set_visible(visible);
                    let entry = library.item(*item);
                    let volume = entry.map_or(1.0_f32, |entry| entry.volume);
                    let muted = playback.muted
                        || playback.silenced == Some(*item)
                        || entry.is_none_or(|entry| entry.muted);
                    let was = scene.is_playing();
                    scene.apply_language(language);
                    scene.apply_playback(playing, playback.fps, display_hz, muted, volume);
                    if scene.is_playing() {
                        if !was {
                            resumed.push(*item);
                        }
                    } else {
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
            .filter(|(item, _)| {
                self.nodes
                    .get(item)
                    .is_some_and(|node| node.layers().keys().any(&should))
            })
            .map(|(item, unloaded)| (*item, unloaded.time))
            .collect();
        playing_count += reloading.len();
        for item in resumed {
            self.unload.cancel(item);
        }
        for item in idle {
            self.unload.schedule(item, playback.stop_after);
        }
        for (item, time) in reloading {
            let scene = library
                .item(item)
                .is_some_and(|entry| entry.kind == ItemKind::Scene);
            if scene {
                self.reload_scene(item, library);
            } else {
                self.reload_video(item, time, library);
            }
        }
        self.playing = playing_count;
        self.watch_pointer();
        if assets_changed {
            self.reload_scene_nodes(library);
        }
    }

    fn watch_pointer(&mut self) {
        let wanted = self.nodes.values().any(|node| match node {
            Node::Scene(scene) => scene.is_playing(),
            Node::Page(page) => page.is_playing(),
            _ => false,
        });
        if !wanted {
            self.pointer = None;
        } else if self.pointer.is_none() {
            self.pointer = PointerMonitor::start(self.mtm);
        }
    }

    pub fn on_pointer(&self, event: PointerEvent) {
        for (key, surface) in &self.surfaces {
            let frame = surface.frame;
            let point = CGPoint::new(
                event.location.x - frame.origin.x,
                event.location.y - frame.origin.y,
            );
            let inside = (0.0..frame.size.width).contains(&point.x)
                && (0.0..frame.size.height).contains(&point.y);
            let held = matches!(event.kind, PointerKind::Drag | PointerKind::Up);
            if !surface.active || !(inside || held) {
                continue;
            }
            match surface.item.and_then(|item| self.nodes.get(&item)) {
                Some(Node::Scene(scene)) if scene.is_playing() => {
                    scene.point(key, event.kind, point);
                }
                Some(Node::Page(page)) => page.point(key, event.kind, point),
                _ => {}
            }
        }
    }

    fn reload_scene_nodes(&mut self, library: &Library) {
        let items: Vec<ItemId> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.scene().is_some())
            .map(|(item, _)| *item)
            .collect();
        for item in items {
            self.rehome(item, library);
        }
    }

    fn ensure_node(&mut self, item: ItemId, library: &Library) {
        if self.nodes.contains_key(&item) {
            return;
        }
        if let Some(node) = self.build_node(item, library) {
            self.nodes.insert(item, node);
        }
    }

    fn build_node(&mut self, item: ItemId, library: &Library) -> Option<Node> {
        let entry = library.item(item)?;
        let max_px = usize::try_from(self.display.max_px()).unwrap_or(0);
        return match entry.kind {
            ItemKind::Video => Some(Node::Video(VideoNode::new(self.mtm, item, &entry.path))),
            ItemKind::Gif => GifNode::new(item, &entry.path, max_px).map(Node::Gif),
            ItemKind::Web => PageNode::new(
                self.mtm,
                item,
                Path::new(&entry.path),
                &entry.properties,
                self.page_fps,
            )
            .map(Node::Page)
            .or_else(|| ImageNode::new(&entry.picture()).map(Node::Image)),
            ItemKind::Scene => self
                .build_scene_node(item, library, 0.0, None)
                .map(|mut node| {
                    if let Some(scene) = node.scene_mut() {
                        scene.set_poster(
                            upright_image(&scene::first_frame_path(Path::new(&entry.path)))
                                .or_else(|| upright_image(Path::new(&entry.picture()))),
                        );
                    }
                    return node;
                })
                .or_else(|| ImageNode::new(&entry.picture()).map(Node::Image)),
            ItemKind::Image => ImageNode::new(&entry.picture()).map(Node::Image),
        };
    }

    pub fn rehome(&mut self, item: ItemId, library: &Library) {
        self.unload.cancel(item);
        if let Some(time) = self
            .unload
            .unloaded
            .get(&item)
            .map(|unloaded| unloaded.time)
        {
            self.reload_video(item, time, library);
            return;
        }
        let Some(node) = self.nodes.get_mut(&item) else {
            return;
        };
        if let Some(video) = node.video_mut() {
            let time = video.current_time();
            video.apply_playback(false, true, 0.0, 1.0);
            self.reload_video(item, time, library);
            return;
        }
        let keys: Vec<SurfaceKey> = node.layers().keys().cloned().collect();
        let old_is_scene = node.scene().is_some();
        if old_is_scene {
            self.scene_states.remove(&item);
            let Some(mut fresh) = self.build_scene_node(item, library, 0.0, None) else {
                if matches!(
                    self.scene_states.get(&item),
                    Some(SceneUiState::Failed { .. })
                ) {
                    self.replace_scene_with_cover(item, library);
                }
                return;
            };
            if let Some(scene) = fresh.scene_mut() {
                let entry = library.item(item);
                let volume = entry.map_or(1.0_f32, |entry| entry.volume);
                let muted = self.page_muted
                    || self.page_silenced == Some(item)
                    || entry.is_none_or(|entry| entry.muted);
                scene.apply_language(self.scene_language);
                scene.apply_playback(true, self.page_fps, self.display.max_hz, muted, volume);
            }
            layer::without_actions(|| {
                let Some(mut old) = self.nodes.insert(item, fresh) else {
                    return;
                };
                for key in &keys {
                    if let Some(layer) = old.layers_mut().take(key)
                        && let Some(previous) = self.retired_layers.insert(key.clone(), layer)
                    {
                        previous.removeFromSuperlayer();
                    }
                }
                for key in &keys {
                    self.attach(item, key);
                }
                self.apply_frames(library);
            });
            self.scene_unloads.remove(&item);
            return;
        }
        let Some(mut fresh) = self.build_node(item, library) else {
            return;
        };
        if let Some(page) = fresh.page_mut() {
            let entry = library.item(item);
            let volume = entry.map_or(1.0_f32, |entry| entry.volume);
            let muted = self.page_muted
                || library.item(item).is_none_or(|entry| entry.muted)
                || self.page_silenced == Some(item);
            page.start();
            page.apply_playback(true, muted, volume, self.page_fps);
        }
        if let Some(scene) = fresh.scene_mut() {
            let entry = library.item(item);
            let volume = entry.map_or(1.0_f32, |entry| entry.volume);
            let muted = self.page_muted
                || self.page_silenced == Some(item)
                || entry.is_none_or(|entry| entry.muted);
            scene.apply_language(self.scene_language);
            scene.apply_playback(true, self.page_fps, self.display.max_hz, muted, volume);
        }
        layer::without_actions(|| {
            let Some(mut old) = self.nodes.insert(item, fresh) else {
                return;
            };
            for key in &keys {
                self.attach(item, key);
            }
            self.apply_frames(library);
            old.layers_mut().clear();
        });
    }

    pub fn on_page_event(&mut self, event: PageEvent) -> PageUpdate {
        let mut update = PageUpdate::default();
        let item = match &event {
            PageEvent::Loaded { item, .. }
            | PageEvent::Failed { item, .. }
            | PageEvent::Crashed { item, .. }
            | PageEvent::Message { item, .. }
            | PageEvent::Snapshot { item, .. }
            | PageEvent::DetachDeadline { item, .. } => *item,
        };
        let Some(page) = self.nodes.get_mut(&item).and_then(Node::page_mut) else {
            return update;
        };
        let was_playing = page.is_playing();
        match event {
            PageEvent::Loaded { generation, .. } => page.on_loaded(generation),
            PageEvent::Failed {
                generation,
                message,
                ..
            } => page.on_failed(generation, &message),
            PageEvent::Crashed { generation, .. } => page.on_crashed(generation),
            PageEvent::Message {
                generation, text, ..
            } => page.on_message(generation, &text),
            PageEvent::Snapshot {
                generation,
                poster,
                result,
                ..
            } => update.still = page.on_snapshot(generation, poster, result),
            PageEvent::DetachDeadline { generation, .. } => page.on_detach_deadline(generation),
        }
        update.playing = was_playing != page.is_playing();
        return update;
    }

    pub fn page_set_properties(&mut self, item: ItemId, payload: &serde_json::Value) {
        if let Some(page) = self.nodes.get_mut(&item).and_then(Node::page_mut) {
            page.set_properties(payload);
        }
    }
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
            hotkey: None,
            favorite: false,
            used_at: None,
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
            workshop: None,
            properties: std::collections::BTreeMap::new(),
            bytes: None,
        };
        assert_eq!(item.geometry(), proto::Geometry::default());
        item.modes.insert(
            proto::FillMode::Custom,
            proto::Geometry {
                x: 0.5,
                y: 0.0,
                zoom: 2.0,
            },
        );
        assert_eq!(
            item.geometry(),
            proto::Geometry {
                x: 0.5,
                y: 0.0,
                zoom: 2.0
            }
        );
    }
}
