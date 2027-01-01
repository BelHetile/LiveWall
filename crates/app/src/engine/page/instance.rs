use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSView, NSViewLayerContentsRedrawPolicy};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSTimer;
use objc2_quartz_core::{CALayer, kCAGravityResize};

use crate::app::Event;
use crate::engine::layer::{set_image, without_actions};
use crate::model::ItemId;
use crate::platform::spaces::SurfaceKey;
use crate::platform::{cancel_timer, schedule_timer};

use super::rules::RandomLimit;
use super::rules::host_call;
use super::view;
use super::view::PageView;
use super::{PageEvent, PageNode};

const DETACH_DEADLINE: f64 = 0.35;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(super) struct Stage {
    pub(super) key: SurfaceKey,
    view: Retained<NSView>,
    layer: Retained<CALayer>,
}

impl Stage {
    fn new(mtm: MainThreadMarker, key: &SurfaceKey, frame: CGRect) -> Self {
        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::Never);
        let layer = view.layer().unwrap_or_else(CALayer::layer);
        layer.setContentsGravity(unsafe { kCAGravityResize });
        return Self {
            key: key.clone(),
            view,
            layer,
        };
    }

    fn show(&self, image: Option<&CFRetained<CGImage>>) {
        match image {
            Some(image) => set_image(&self.layer, image),
            None => unsafe { self.layer.setContents(None) },
        }
    }
}

#[allow(clippy::struct_excessive_bools)]
pub(super) struct Instance {
    pub(super) view: PageView,
    pub(super) generation: u64,
    pub(super) snapshot_pending: bool,
    pub(super) loaded: bool,
    pub(super) paused: bool,
    pub(super) detached: bool,
    pub(super) audio_listening: bool,
    pub(super) media_listening: bool,
    pub(super) crashed: bool,
    pub(super) gave_up: bool,
    pub(super) rebuilds: Vec<Instant>,
    pub(super) random_limit: RandomLimit,
    pub(super) detach_timer: Option<Retained<NSTimer>>,
}

impl Instance {
    fn new(view: PageView, generation: u64) -> Self {
        return Self {
            view,
            generation,
            snapshot_pending: false,
            loaded: false,
            paused: false,
            detached: false,
            audio_listening: false,
            media_listening: false,
            crashed: false,
            gave_up: false,
            rebuilds: Vec::new(),
            random_limit: RandomLimit::default(),
            detach_timer: None,
        };
    }

    pub(super) fn is_ready(&self) -> bool {
        return self.loaded && !self.gave_up;
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        cancel_timer(self.detach_timer.take());
        self.view.webview.removeFromSuperview();
        self.view.stop();
    }
}

impl PageNode {
    fn create_instance(&self) -> Option<Instance> {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        let view = view::create(
            self.mtm,
            self.item,
            generation,
            &self.project.entry,
            &self.project.root,
        )?;
        view.set_muted(self.muted);
        return Some(Instance::new(view, generation));
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        if self.stages.iter().any(|stage| stage.key == *key) {
            return;
        }
        if self.instance.is_none() {
            self.instance = self.create_instance();
        }
        if self.instance.is_none() {
            return;
        }
        let container = view::content_view(root);
        let size = container
            .as_ref()
            .map_or(CGSize::ZERO, |container| container.bounds().size);
        let stage = Stage::new(self.mtm, key, CGRect::new(CGPoint::ZERO, size));
        self.layers.add_view(
            key,
            stage.view.clone(),
            stage.layer.clone(),
            container.as_deref(),
        );
        self.stages.push(stage);
        if self.live.is_none() {
            self.live = Some(key.clone());
        }
        self.sync_stages();
    }

    pub fn forget_key(&mut self, key: &SurfaceKey) {
        self.stages.retain(|stage| stage.key != *key);
        if self.live.as_ref() == Some(key) {
            self.live = self.stages.first().map(|stage| stage.key.clone());
            self.sync_stages();
        }
    }

    pub fn set_live(&mut self, key: &SurfaceKey) {
        if self.live.as_ref() == Some(key) || !self.stages.iter().any(|stage| stage.key == *key) {
            return;
        }
        self.live = Some(key.clone());
        self.sync_stages();
        if self.playing
            && self
                .instance
                .as_ref()
                .is_some_and(|instance| instance.is_ready() && !instance.detached)
        {
            self.request_snapshot(false);
        }
    }

    pub(super) fn sync_stages(&self) {
        let webview = self
            .instance
            .as_ref()
            .filter(|instance| !instance.detached)
            .map(|instance| &instance.view.webview);
        let still = self.snapshot.as_ref().or(self.cover.as_ref());
        without_actions(|| {
            for stage in &self.stages {
                if let Some(webview) = webview
                    && self.live.as_ref() == Some(&stage.key)
                {
                    if !webview.isDescendantOf(&stage.view) {
                        stage.view.addSubview(webview);
                    }
                    stage.show(None);
                } else {
                    stage.show(still);
                }
            }
        });
        self.fit_view();
    }

    pub(super) fn fit_view(&self) {
        if let Some(instance) = &self.instance
            && let Some(stage) = self
                .stages
                .iter()
                .find(|stage| self.live.as_ref() == Some(&stage.key))
        {
            instance.view.webview.setFrame(stage.view.bounds());
        }
    }

    pub(super) fn pause_instance(&mut self) {
        let item = self.item;
        let Some(instance) = &mut self.instance else {
            return;
        };
        if instance.gave_up {
            return;
        }
        if instance.loaded && !instance.paused {
            instance
                .view
                .eval(&host_call("setPaused", &["true".to_string()]));
            instance.paused = true;
        }
        instance.view.set_media_suspended(true);
        if !instance.loaded {
            return;
        }
        if instance.detach_timer.is_none() && !instance.detached {
            let generation = instance.generation;
            instance.detach_timer = Some(schedule_timer(DETACH_DEADLINE, false, move || {
                Event::Page(PageEvent::DetachDeadline { item, generation })
            }));
        }
        self.request_snapshot(true);
    }

    pub(super) fn resume_instance(&mut self) {
        let Some(instance) = &mut self.instance else {
            return;
        };
        if instance.gave_up {
            return;
        }
        if instance.crashed {
            self.try_rebuild();
            return;
        }
        cancel_timer(instance.detach_timer.take());
        let detached = std::mem::take(&mut instance.detached);
        instance.view.set_media_suspended(false);
        if instance.loaded {
            instance
                .view
                .eval(&host_call("setPaused", &["false".to_string()]));
        }
        instance.paused = false;
        if detached {
            self.sync_stages();
        }
    }

    pub fn on_snapshot(
        &mut self,
        generation: u64,
        poster: bool,
        result: Result<CFRetained<CGImage>, String>,
    ) -> bool {
        let Some(instance) = self.current(generation) else {
            return false;
        };
        if instance.gave_up {
            return false;
        }
        instance.snapshot_pending = false;
        let updated = result.is_ok();
        match result {
            Ok(image) => {
                self.snapshot = Some(image);
                self.snapshot_version += 1;
                self.sync_stages();
            }
            Err(message) => {
                tracing::warn!(item = %self.item, %message, "web wallpaper snapshot failed");
            }
        }
        if poster {
            self.detach_paused();
        }
        return updated;
    }

    pub fn on_detach_deadline(&mut self, generation: u64) {
        let Some(instance) = self.current(generation) else {
            return;
        };
        instance.detach_timer = None;
        self.detach_paused();
    }

    fn detach_paused(&mut self) {
        if self.playing {
            return;
        }
        let Some(instance) = &mut self.instance else {
            return;
        };
        if instance.detached || !instance.is_ready() {
            return;
        }
        cancel_timer(instance.detach_timer.take());
        instance.view.webview.removeFromSuperview();
        instance.detached = true;
        self.sync_stages();
    }

    pub(super) fn rebuild_instance(&mut self) {
        let Some(mut fresh) = self.create_instance() else {
            return;
        };
        if let Some(old) = &mut self.instance {
            fresh.rebuilds = std::mem::take(&mut old.rebuilds);
        }
        self.instance = Some(fresh);
        self.sync_stages();
    }
}

pub fn remove_data_store(item: ItemId) {
    view::remove_data_store(item);
}
