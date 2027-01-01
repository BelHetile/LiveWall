use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use scene::GpuContext;

use crate::app::Event;
use crate::engine::image::ImageNode;
use crate::engine::layer::without_actions;
use crate::engine::node::Node;
use crate::engine::scene::state::{SceneFailure, SceneUiState};
use crate::engine::scene::{SceneEvent, SceneNews, SceneNode, SceneSetup};
use crate::engine::stills::Still;
use crate::engine::transitions::ActiveTransition;
use crate::engine::{Engine, transition};
use crate::model::{ItemId, ItemKind, Library};
use crate::platform::schedule_timer;
use crate::platform::spaces::SurfaceKey;

const LOAD_TIMEOUT: f64 = 60.0;

static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(1);
static NEXT_UNLOAD_REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SceneUpdate {
    None,
    Still,
    Changed,
    Unloaded,
}

impl Engine {
    pub fn scene_state(&self, item: ItemId) -> Option<&SceneUiState> {
        return self.scene_states.get(&item);
    }

    pub(in crate::engine) fn display_px(&self) -> (u32, u32) {
        let size = self.display.frame.size;
        let scale = self.display.scale;
        return (
            dimension(size.width * scale),
            dimension(size.height * scale),
        );
    }

    pub(in crate::engine) fn ensure_gpu(&mut self) -> Option<Arc<GpuContext>> {
        if let Some(gpu) = &self.gpu {
            if !gpu.is_device_lost() {
                return Some(Arc::clone(gpu));
            }
            self.gpu = None;
        }
        match GpuContext::new() {
            Ok(gpu) => {
                let gpu = Arc::new(gpu);
                self.gpu = Some(Arc::clone(&gpu));
                return Some(gpu);
            }
            Err(error) => {
                tracing::warn!(%error, "cannot create the scene graphics context");
                return None;
            }
        }
    }

    pub(in crate::engine) fn release_gpu_if_idle(&mut self) {
        let scene_nodes = self
            .nodes
            .values()
            .any(|node| matches!(node, Node::Scene(_)));
        if !scene_nodes && !self.stills.has_scene_jobs() {
            self.gpu = None;
        }
    }

    pub(in crate::engine) fn build_scene_node(
        &mut self,
        item: ItemId,
        library: &Library,
        start_time: f64,
        storage: Option<String>,
    ) -> Option<Node> {
        let entry = library.item(item)?;
        if matches!(
            self.scene_states.get(&item),
            Some(SceneUiState::Failed { .. })
        ) {
            return None;
        }
        let Some(gpu) = self.ensure_gpu() else {
            self.scene_states.insert(
                item,
                SceneUiState::Failed {
                    reason: SceneFailure::Load("no usable graphics card".into()),
                },
            );
            return None;
        };
        let setup = SceneSetup {
            item,
            dir: PathBuf::from(&entry.path),
            properties: entry.properties.clone(),
            shared: self.scene_assets.clone(),
            display_px: self.display_px(),
            gpu,
            language: self.scene_language,
            fps: self.page_fps,
            display_hz: self.display.max_hz,
            scale: self.display.scale,
            start_time,
            storage,
        };
        let mut node = SceneNode::new(setup);
        let generation = node.generation;
        let timer = schedule_timer(LOAD_TIMEOUT, false, move || {
            return Event::Scene(SceneEvent {
                item,
                generation,
                news: SceneNews::LoadTimeout,
            });
        });
        node.set_load_timer(timer);
        self.scene_states.insert(item, SceneUiState::Loading);
        return Some(Node::Scene(node));
    }

    pub fn apply_scene_properties(&mut self, item: ItemId, library: &Library) {
        if library
            .item(item)
            .is_none_or(|entry| entry.kind != ItemKind::Scene)
        {
            return;
        }
        let loading = self
            .scene_states
            .get(&item)
            .is_some_and(SceneUiState::is_loading)
            && self
                .nodes
                .get(&item)
                .is_some_and(|node| node.scene().is_some());
        if loading {
            self.scene_pending_reloads.insert(item);
            return;
        }
        self.reload_scene_properties(item, library);
    }

    pub fn preview_scene_properties(&mut self, item: ItemId, library: &Library) {
        if matches!(
            self.scene_states.get(&item),
            Some(SceneUiState::Ready { .. })
        ) && let Some(entry) = library.item(item)
            && let Some(scene) = self.scene_mut(item)
        {
            scene.set_properties(entry.properties.clone(), true);
        }
    }

    fn reload_scene_properties(&mut self, item: ItemId, library: &Library) {
        let is_ready = matches!(
            self.scene_states.get(&item),
            Some(SceneUiState::Ready { .. })
        );
        if is_ready
            && let Some(entry) = library.item(item)
            && let Some(scene) = self.scene_mut(item)
        {
            scene.set_properties(entry.properties.clone(), false);
            return;
        }
        self.scene_states.remove(&item);
        if self.nodes.contains_key(&item) && !self.unload.unloaded.contains_key(&item) {
            self.rehome(item, library);
        }
    }

    fn finish_pending_scene_reload(&mut self, item: ItemId, library: &Library) {
        if self.scene_pending_reloads.remove(&item) {
            self.reload_scene_properties(item, library);
        }
    }

    fn scene_mut(&mut self, item: ItemId) -> Option<&mut SceneNode> {
        return self.nodes.get_mut(&item).and_then(Node::scene_mut);
    }

    pub fn on_scene_event(&mut self, event: SceneEvent, library: &Library) -> SceneUpdate {
        let SceneEvent {
            item,
            generation,
            news,
        } = event;
        let Some(scene) = self
            .scene_mut(item)
            .filter(|scene| scene.generation == generation)
        else {
            return SceneUpdate::None;
        };
        match news {
            SceneNews::Loaded {
                static_scene,
                skipped,
                usage,
            } => {
                scene.cancel_load_timer();
                scene.usage = usage;
                if !skipped.is_empty() {
                    tracing::info!(%item, skipped = ?skipped, "scene loaded with skipped parts");
                }
                let state = SceneUiState::Ready {
                    static_scene,
                    skipped,
                };
                self.scene_states.insert(item, state);
                self.finish_pending_scene_reload(item, library);
                return SceneUpdate::Changed;
            }
            SceneNews::Usage(usage) => scene.usage = usage,
            SceneNews::Failed(reason) => return self.fail_scene(item, reason, library),
            SceneNews::LoadTimeout => {
                let state = self.scene_states.get(&item);
                if state.is_some_and(SceneUiState::is_loading) {
                    return self.fail_scene(item, SceneFailure::Timeout, library);
                }
            }
            SceneNews::NeedsRebuild { time, storage } => {
                let playing = scene.is_playing();
                self.scene_states.remove(&item);
                self.scene_unloads.remove(&item);
                self.replace_scene(item, library, time, storage, playing);
                return SceneUpdate::Changed;
            }
            SceneNews::Frame(key) => self.reveal_scene(item, &key),
            SceneNews::Snapshot(Ok(image)) => {
                scene.snapshot = Some(image);
                scene.snapshot_version = NEXT_SNAPSHOT.fetch_add(1, Ordering::SeqCst);
                return SceneUpdate::Still;
            }
            SceneNews::Snapshot(Err(message)) => {
                tracing::warn!(%item, %message, "scene snapshot failed");
            }
            SceneNews::Unloaded {
                request_id,
                time,
                image,
            } => {
                if self.scene_unloads.get(&item) != Some(&request_id) {
                    return SceneUpdate::None;
                }
                self.scene_unloads.remove(&item);
                self.finish_scene_unload(item, time, image, library);
                return SceneUpdate::Unloaded;
            }
        }
        return SceneUpdate::None;
    }

    fn fail_scene(&mut self, item: ItemId, reason: SceneFailure, library: &Library) -> SceneUpdate {
        tracing::warn!(%item, reason = ?reason, "scene could not be played; showing its cover");
        if let Some(scene) = self.scene_mut(item) {
            scene.cancel_load_timer();
        }
        if reason == SceneFailure::DeviceLost {
            self.gpu = None;
        }
        self.scene_states
            .insert(item, SceneUiState::Failed { reason });
        self.scene_unloads.remove(&item);
        self.replace_scene_with_cover(item, library);
        self.release_gpu_if_idle();
        self.finish_pending_scene_reload(item, library);
        return SceneUpdate::Changed;
    }

    fn reveal_scene(&mut self, item: ItemId, key: &SurfaceKey) {
        if self.surfaces.get(key).and_then(|surface| surface.item) != Some(item) {
            return;
        }
        let Some(scene) = self.scene_mut(item) else {
            return;
        };
        let Some(layer) = scene.layers.layer(key) else {
            return;
        };
        without_actions(|| layer.setHidden(false));
        scene.reveal(key);
        self.remove_retired(key);
        self.complete_deferred(key);
    }

    fn surface_keys(&self, item: ItemId) -> Vec<SurfaceKey> {
        return self
            .nodes
            .get(&item)
            .map(|node| node.layers().keys().cloned().collect())
            .unwrap_or_default();
    }

    pub(in crate::engine) fn replace_scene_with_cover(&mut self, item: ItemId, library: &Library) {
        let Some(entry) = library.item(item) else {
            return;
        };
        let keys = self.surface_keys(item);
        let Some(image) = ImageNode::new(&entry.picture()) else {
            if let Some(mut node) = self.nodes.remove(&item) {
                node.layers_mut().clear();
            }
            for key in &keys {
                self.remove_retired(key);
                self.complete_deferred(key);
            }
            self.prune_orphans();
            return;
        };
        without_actions(|| {
            let Some(mut old) = self.nodes.insert(item, Node::Image(image)) else {
                return;
            };
            for key in &keys {
                self.attach(item, key);
            }
            self.apply_frames(library);
            old.layers_mut().clear();
        });
        for key in &keys {
            self.remove_retired(key);
            self.complete_deferred(key);
        }
        self.prune_orphans();
    }

    fn finish_scene_unload(
        &mut self,
        item: ItemId,
        time: f64,
        image: Result<CFRetained<CGImage>, String>,
        library: &Library,
    ) {
        let Some(entry) = library.item(item) else {
            return;
        };
        if self.nodes.get(&item).and_then(Node::scene).is_none() {
            return;
        }
        let image = image
            .inspect_err(|message| {
                tracing::warn!(%item, %message, "cannot capture the last scene frame");
            })
            .ok();
        let still = image.as_ref().map(|image| {
            let version = NEXT_SNAPSHOT.fetch_add(1, Ordering::SeqCst);
            let visibility = library.visibility(entry);
            return self
                .stills
                .ensure_snapshot(entry, version, time, visibility, image);
        });
        let still = still.unwrap_or_else(|| {
            let picture = entry.picture();
            if std::path::Path::new(&picture).is_file() {
                Still::Ready(picture)
            } else {
                self.ensure_still(entry, time, library.visibility(entry))
            }
        });
        match still {
            Still::Ready(path) => {
                self.perform_unload(item, &path, time, library, image);
            }
            Still::Pending(path) => self.unload.wait_for(item, &path, time),
        }
        self.release_gpu_if_idle();
    }

    fn replace_scene(
        &mut self,
        item: ItemId,
        library: &Library,
        start_time: f64,
        storage: Option<String>,
        playing: bool,
    ) {
        let Some(entry) = library.item(item) else {
            return;
        };
        let keys = self.surface_keys(item);
        let visible = self
            .nodes
            .get(&item)
            .and_then(Node::scene)
            .map(|scene| scene.visible().to_vec())
            .unwrap_or_default();
        let Some(mut fresh) = self.build_scene_node(item, library, start_time, storage) else {
            self.replace_scene_with_cover(item, library);
            return;
        };
        if let Some(scene) = fresh.scene_mut() {
            let muted = self.page_muted || self.page_silenced == Some(item) || entry.muted;
            scene.set_visible(visible);
            scene.apply_playback(
                playing,
                self.page_fps,
                self.display.max_hz,
                muted,
                entry.volume,
            );
        }
        without_actions(|| {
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
    }

    pub(in crate::engine) fn reload_scene(&mut self, item: ItemId, library: &Library) {
        self.unload.cancel(item);
        self.unload.uncover(item);
        self.scene_unloads.remove(&item);
        let unloaded = self.unload.unloaded.remove(&item);
        let start_time = unloaded.map_or(0.0, |unloaded| unloaded.time);
        self.replace_scene(item, library, start_time, None, true);
    }

    pub(in crate::engine) fn request_scene_unload(&mut self, item: ItemId) {
        if self.scene_unloads.contains_key(&item) {
            return;
        }
        let Some(scene) = self.nodes.get(&item).and_then(Node::scene) else {
            return;
        };
        let request_id = NEXT_UNLOAD_REQUEST.fetch_add(1, Ordering::SeqCst);
        scene.capture_unload(request_id);
        self.scene_unloads.insert(item, request_id);
    }

    pub fn shutdown_scenes(&mut self) {
        for node in self.nodes.values_mut() {
            if let Some(scene) = node.scene_mut() {
                scene.shutdown();
            }
        }
    }

    pub(in crate::engine) fn remove_retired(&mut self, key: &SurfaceKey) {
        if let Some(layer) = self.retired_layers.remove(key) {
            without_actions(|| layer.removeFromSuperlayer());
        }
    }

    pub(in crate::engine) fn complete_deferred(&mut self, key: &SurfaceKey) {
        let Some(entry) = self.deferred.remove(key) else {
            return;
        };
        let Some(new) = self.surfaces.get(key).and_then(|surface| surface.item) else {
            self.detach(entry.old, key);
            self.prune_orphans();
            return;
        };
        let Some(spec) = entry.spec.filter(|spec| !spec.instant()) else {
            self.detach(entry.old, key);
            self.prune_orphans();
            return;
        };
        let Some(layer) = self
            .nodes
            .get(&new)
            .and_then(|node| node.layers().layer(key))
        else {
            self.detach(entry.old, key);
            self.prune_orphans();
            return;
        };
        transition::apply(&layer, &spec);
        let timer = schedule_timer(spec.timer_seconds(), false, {
            let key = key.clone();
            move || Event::TransitionDone { key: key.clone() }
        });
        self.transitions.insert(
            key.clone(),
            ActiveTransition {
                old: entry.old,
                layer,
                timer,
            },
        );
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn dimension(value: f64) -> u32 {
    let value = value.round();
    if !value.is_finite() || value <= 1.0 {
        return 1;
    }
    return value.min(f64::from(u32::MAX)) as u32;
}
