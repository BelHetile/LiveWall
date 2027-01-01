use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use objc2::Message;
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSTimer;
use objc2_quartz_core::{CALayer, kCAGravityResize};

use crate::app::Event;
use crate::engine::layer::set_image;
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

#[allow(clippy::struct_excessive_bools)]
pub(super) struct Instance {
    pub(super) key: SurfaceKey,
    pub(super) view: PageView,
    pub(super) generation: u64,
    pub(super) root: Option<Retained<CALayer>>,
    pub(super) container: Option<Retained<NSView>>,
    pub(super) poster_layer: Option<Retained<CALayer>>,
    pub(super) frame: CGRect,
    pub(super) snapshot: Option<CFRetained<CGImage>>,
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
    pub(super) fn is_ready(&self) -> bool {
        return self.loaded && !self.gave_up;
    }

    pub(super) fn show_poster(&mut self, fallback: Option<&CFRetained<CGImage>>) {
        let Some(root) = &self.root else {
            return;
        };
        let Some(image) = self.snapshot.as_ref().or(fallback) else {
            return;
        };
        let poster = self.poster_layer.get_or_insert_with(|| {
            let layer = CALayer::layer();
            layer.setContentsGravity(unsafe { kCAGravityResize });
            layer.setFrame(self.frame);
            root.addSublayer(&layer);
            layer
        });
        poster.setFrame(self.frame);
        set_image(poster, image);
    }

    fn remove_poster(&mut self) {
        if let Some(poster) = self.poster_layer.take() {
            poster.removeFromSuperlayer();
        }
    }

    fn reattach(&mut self) {
        self.remove_poster();
        let Some(container) = &self.container else {
            return;
        };
        let frame = if self.frame.size.width > 0.0 && self.frame.size.height > 0.0 {
            self.frame
        } else {
            CGRect::new(CGPoint::ZERO, container.bounds().size)
        };
        self.view.webview.setFrame(frame);
        self.view.webview.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.addSubview(&self.view.webview);
        self.detached = false;
    }

    fn stop(&mut self) {
        cancel_timer(self.detach_timer.take());
        self.remove_poster();
        self.view.webview.removeFromSuperview();
        self.view.stop();
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop();
    }
}

impl PageNode {
    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        if self.instances.iter().any(|instance| instance.key == *key) {
            return;
        }
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        let Some(view) = view::create(
            self.mtm,
            self.item,
            generation,
            &self.project.entry,
            &self.project.root,
        ) else {
            return;
        };
        view.set_muted(self.muted);
        let container = view::content_view(root);
        let layer = view.webview.layer().unwrap_or_else(CALayer::layer);
        self.layers.add_view(
            key,
            view.webview.clone().into_super(),
            layer,
            container.as_deref(),
        );
        let frame = container.as_ref().map_or_else(
            || CGRect::new(CGPoint::ZERO, CGSize::new(0.0, 0.0)),
            |container| CGRect::new(CGPoint::ZERO, container.bounds().size),
        );
        view.webview.setFrame(frame);
        self.instances.push(Instance {
            key: key.clone(),
            view,
            generation,
            root: Some(root.retain()),
            container,
            poster_layer: None,
            frame,
            snapshot: None,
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
        });
    }

    pub fn forget_key(&mut self, key: &SurfaceKey) {
        if let Some(index) = self
            .instances
            .iter()
            .position(|instance| instance.key == *key)
        {
            let mut instance = self.instances.remove(index);
            instance.stop();
        }
    }

    pub(super) fn pause_instance(&mut self, index: usize) {
        let item = self.item;
        let Some(instance) = self.instances.get_mut(index) else {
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
        if !instance.snapshot_pending {
            instance.snapshot_pending = true;
            instance.view.snapshot(item, instance.generation, true);
        }
        if instance.detach_timer.is_none() && !instance.detached {
            let generation = instance.generation;
            instance.detach_timer = Some(schedule_timer(DETACH_DEADLINE, false, move || {
                Event::Page(PageEvent::DetachDeadline { item, generation })
            }));
        }
    }

    pub(super) fn resume_instance(&mut self, index: usize) {
        let Some(instance) = self.instances.get(index) else {
            return;
        };
        if instance.gave_up {
            return;
        }
        if instance.crashed {
            self.try_rebuild(index);
            return;
        }
        let instance = &mut self.instances[index];
        cancel_timer(instance.detach_timer.take());
        if instance.detached {
            instance.reattach();
        }
        instance.view.set_media_suspended(false);
        if instance.loaded {
            instance
                .view
                .eval(&host_call("setPaused", &["false".to_string()]));
        }
        instance.paused = false;
    }

    pub fn on_snapshot(
        &mut self,
        generation: u64,
        poster: bool,
        result: Result<CFRetained<CGImage>, String>,
    ) -> bool {
        let Some(index) = self.index_of(generation) else {
            return false;
        };
        if self.instances[index].gave_up {
            return false;
        }
        self.instances[index].snapshot_pending = false;
        let updated = result.is_ok();
        match result {
            Ok(image) => {
                self.instances[index].snapshot = Some(image.clone());
                self.snapshot = Some(image);
                self.snapshot_version += 1;
            }
            Err(message) => {
                tracing::warn!(item = %self.item, %message, "web wallpaper snapshot failed");
            }
        }
        if poster && !self.playing && self.instances[index].loaded {
            if self.instances[index].detached {
                let fallback = self.snapshot.clone();
                self.instances[index].show_poster(fallback.as_ref());
            } else {
                self.detach_instance(index);
            }
        }
        return updated;
    }

    pub fn on_detach_deadline(&mut self, generation: u64) {
        let Some(index) = self.index_of(generation) else {
            return;
        };
        self.instances[index].detach_timer = None;
        if !self.playing && self.instances[index].loaded {
            self.detach_instance(index);
        }
    }

    fn detach_instance(&mut self, index: usize) {
        if self.instances[index].detached || self.instances[index].gave_up {
            return;
        }
        cancel_timer(self.instances[index].detach_timer.take());
        if !self
            .layers
            .keys()
            .any(|key| *key == self.instances[index].key)
        {
            return;
        }
        self.instances[index].view.webview.removeFromSuperview();
        self.instances[index].detached = true;
        let fallback = self.snapshot.clone();
        self.instances[index].show_poster(fallback.as_ref());
    }

    pub(super) fn rebuild_instance(&mut self, index: usize) {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        let Some(fresh) = view::create(
            self.mtm,
            self.item,
            generation,
            &self.project.entry,
            &self.project.root,
        ) else {
            return;
        };
        fresh.set_muted(self.muted);
        let (key, container, frame) = {
            let instance = &self.instances[index];
            (
                instance.key.clone(),
                instance.container.clone(),
                instance.frame,
            )
        };
        let layer = fresh.webview.layer().unwrap_or_else(CALayer::layer);
        fresh.webview.setFrame(frame);
        {
            let instance = &mut self.instances[index];
            cancel_timer(instance.detach_timer.take());
            instance.view.stop();
            instance.remove_poster();
            instance.view = fresh;
            instance.generation = generation;
            instance.loaded = false;
            instance.paused = false;
            instance.detached = false;
            instance.snapshot_pending = false;
            instance.audio_listening = false;
            instance.media_listening = false;
            instance.crashed = false;
        }
        self.layers.replace_view(
            &key,
            self.instances[index].view.webview.clone().into_super(),
            layer,
            container.as_deref(),
        );
    }
}

pub fn remove_data_store(item: ItemId) {
    view::remove_data_store(item);
}
