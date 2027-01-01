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
    // The layer of a view goes where the view goes.
    view: Option<Retained<NSView>>,
}

impl Entry {
    fn remove(&self) {
        match &self.view {
            Some(view) => {
                // AppKit keeps a view made before the app runs for good, and its picture would stay with it.
                unsafe { self.layer.setContents(None) };
                view.removeFromSuperview();
            }
            None => self.layer.removeFromSuperlayer(),
        }
    }
}

#[derive(Default)]
pub struct LayerSet {
    entries: Vec<Entry>,
}

impl LayerSet {
    pub fn add(&mut self, key: &SurfaceKey, layer: Retained<CALayer>, root: &CALayer) {
        root.addSublayer(&layer);
        self.entries.push(Entry { key: key.clone(), layer, view: None });
    }

    pub fn add_view(&mut self, key: &SurfaceKey, view: Retained<NSView>, parent: &NSView) {
        parent.addSubview(&view);
        if let Some(layer) = view.layer() {
            self.entries.push(Entry { key: key.clone(), layer, view: Some(view) });
        }
    }

    pub fn detach(&mut self, key: &SurfaceKey) {
        if let Some(index) = self.entries.iter().position(|entry| entry.key == *key) {
            let entry = self.entries.remove(index);
            without_actions(|| entry.remove());
        }
    }

    pub fn clear(&mut self) {
        without_actions(|| self.entries.drain(..).for_each(|entry| entry.remove()));
    }

    pub fn set_frame(&self, key: &SurfaceKey, frame: CGRect, scale: f64) {
        without_actions(|| {
            for entry in self.entries.iter().filter(|entry| entry.key == *key) {
                if let Some(view) = &entry.view {
                    view.setFrame(frame);
                } else if scale.is_finite() && scale > 0.0 {
                    // AppKit maintains backing scale for a view-backed layer;
                    // standalone media layers need the actual target scale.
                    entry.layer.setContentsScale(scale);
                }
                entry.layer.setFrame(frame);
            }
        });
    }

    pub fn show(&self, image: &CFRetained<CGImage>) {
        without_actions(|| self.iter().for_each(|layer| set_image(layer, image)));
    }

    fn find(&self, key: &SurfaceKey) -> Option<&Entry> {
        return self.entries.iter().find(|entry| entry.key == *key);
    }

    pub fn layer(&self, key: &SurfaceKey) -> Option<Retained<CALayer>> {
        return self.find(key).map(|entry| entry.layer.clone());
    }

    pub fn view(&self, key: &SurfaceKey) -> Option<&NSView> {
        return self.find(key)?.view.as_deref();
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

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn check_detached_view(mtm: objc2::MainThreadMarker) {
    use objc2::MainThreadOnly;
    use objc2_core_foundation::{CGPoint, CGSize};

    use crate::media::orient::image_from_pixels;
    use crate::model::scoped_assignment::DisplayKey;
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(8.0, 8.0));
    let make = || NSView::initWithFrame(NSView::alloc(mtm), frame);
    let (parent, view) = (make(), make());
    view.setWantsLayer(true);
    let layer = view.layer().expect("a layer");
    let display = DisplayKey::parse("12345678-abcd-4abc-8abc-000000000001").expect("a display");
    let key = SurfaceKey::new(display, "one");
    let image = image_from_pixels(1, 1, &[10, 20, 30, 255]).expect("a picture");
    let holds = || unsafe { layer.contents() }.is_some();

    for clear in [false, true] {
        let mut layers = LayerSet::default();
        layers.add_view(&key, view.clone(), &parent);
        layers.show(&image);
        assert!(holds() && unsafe { view.superview() }.is_some());
        if clear {
            layers.clear();
        } else {
            layers.detach(&key);
        }
        assert!(!holds() && unsafe { view.superview() }.is_none() && layers.is_empty());
    }
}
