use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_core_graphics::CGImage;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::cf::object;
use crate::platform::spaces::SurfaceKey;

pub fn without_actions<T>(body: impl FnOnce() -> T) -> T {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let result = body();
    CATransaction::commit();
    return result;
}

pub fn set_image(layer: &CALayer, image: &CFRetained<CGImage>) {
    unsafe { layer.setContents(Some(object(&**image))) };
}

struct Entry {
    key: SurfaceKey,
    layer: Retained<CALayer>,
    view: Option<Retained<NSView>>,
}

#[derive(Default)]
pub struct LayerSet {
    entries: Vec<Entry>,
}

impl LayerSet {
    pub fn add(&mut self, key: &SurfaceKey, layer: Retained<CALayer>, root: &CALayer) {
        root.addSublayer(&layer);
        self.entries.push(Entry {
            key: key.clone(),
            layer,
            view: None,
        });
    }

    pub fn add_view(
        &mut self,
        key: &SurfaceKey,
        view: Retained<NSView>,
        layer: Retained<CALayer>,
        container: Option<&NSView>,
    ) {
        if let Some(container) = container {
            container.addSubview(&view);
        }
        self.entries.push(Entry {
            key: key.clone(),
            layer,
            view: Some(view),
        });
    }

    pub fn replace_view(
        &mut self,
        key: &SurfaceKey,
        view: Retained<NSView>,
        layer: Retained<CALayer>,
        container: Option<&NSView>,
    ) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|existing| existing.key == *key)
        {
            if let Some(old) = entry.view.take() {
                old.removeFromSuperview();
            }
            entry.layer = layer;
            if let Some(container) = container {
                container.addSubview(&view);
            }
            entry.view = Some(view);
        } else if let Some(container) = container {
            container.addSubview(&view);
        }
    }

    pub fn take(&mut self, key: &SurfaceKey) -> Option<Retained<CALayer>> {
        let index = self
            .entries
            .iter()
            .position(|existing| existing.key == *key)?;
        let entry = self.entries.remove(index);
        if let Some(view) = entry.view {
            view.removeFromSuperview();
        }
        return Some(entry.layer);
    }

    pub fn detach(&mut self, key: &SurfaceKey) {
        let Some(index) = self
            .entries
            .iter()
            .position(|existing| existing.key == *key)
        else {
            return;
        };
        let entry = self.entries.remove(index);
        remove(&entry);
    }

    pub fn clear(&mut self) {
        without_actions(|| {
            for entry in self.entries.drain(..) {
                remove(&entry);
            }
        });
    }

    pub fn set_frame(&self, key: &SurfaceKey, frame: CGRect) {
        without_actions(|| {
            for entry in self.entries.iter().filter(|existing| existing.key == *key) {
                if let Some(view) = &entry.view {
                    view.setFrame(frame);
                } else {
                    entry.layer.setFrame(frame);
                }
            }
        });
    }

    pub fn show(&self, image: &CFRetained<CGImage>) {
        without_actions(|| {
            for entry in &self.entries {
                set_image(&entry.layer, image);
            }
        });
    }

    pub fn layer(&self, key: &SurfaceKey) -> Option<Retained<CALayer>> {
        return self
            .entries
            .iter()
            .find(|existing| existing.key == *key)
            .map(|entry| entry.layer.clone());
    }

    pub fn iter(&self) -> impl Iterator<Item = &CALayer> {
        return self.entries.iter().map(|entry| &*entry.layer);
    }

    pub fn keys(&self) -> impl Iterator<Item = &SurfaceKey> {
        return self.entries.iter().map(|entry| &entry.key);
    }

    pub fn len(&self) -> usize {
        return self.entries.len();
    }

    pub fn is_empty(&self) -> bool {
        return self.entries.is_empty();
    }
}

fn remove(entry: &Entry) {
    if let Some(view) = &entry.view {
        view.removeFromSuperview();
    } else {
        entry.layer.removeFromSuperlayer();
    }
}
