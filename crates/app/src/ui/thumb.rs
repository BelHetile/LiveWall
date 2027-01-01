use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSColor, NSDraggingImageComponent, NSDraggingImageComponentIconKey, NSImage, NSView,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{NSArray, NSObjectProtocol};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};

use crate::ui::{controls, motion, ns};

const RING_KEY: &str = "ring";

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct Thumb;

    unsafe impl NSObjectProtocol for Thumb {}

    impl Thumb {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(host) = self.layer()
                && let Some(layers) = unsafe { host.sublayers() }
            {
                for layer in &layers {
                    layer.setFrame(host.bounds());
                }
            }
            CATransaction::commit();
        }
    }
);

impl Thumb {
    pub fn new(mtm: MainThreadMarker, radius: CGFloat) -> Retained<Self> {
        let thumb: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), init] };
        thumb.setWantsLayer(true);
        if let Some(host) = thumb.layer() {
            host.setCornerRadius(radius);
            host.setMasksToBounds(true);
            host.setBackgroundColor(Some(&NSColor::quaternaryLabelColor().CGColor()));
            let picture = CALayer::new();
            picture.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            host.addSublayer(&picture);
        }
        thumb.setTranslatesAutoresizingMaskIntoConstraints(false);
        return thumb;
    }

    pub fn within(view: &NSView) -> Option<Retained<Self>> {
        return view
            .subviews()
            .iter()
            .find_map(|sub| sub.downcast::<Self>().ok());
    }

    fn picture(&self) -> Option<Retained<CALayer>> {
        return self
            .layer()
            .and_then(|host| unsafe { host.sublayers() })
            .and_then(|layers| layers.firstObject());
    }

    pub fn show(&self, image: Option<&NSImage>) {
        if let Some(picture) = self.picture() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe { picture.setContents(image.map(|image| image as &AnyObject)) };
            CATransaction::commit();
        }
    }

    pub fn reveal(&self, image: &NSImage) {
        let Some(picture) = self.picture() else {
            return;
        };
        let before = unsafe { picture.contents() };
        let same = before
            .as_deref()
            .is_some_and(|shown| std::ptr::eq(shown, image as &AnyObject));
        if same {
            return;
        }
        self.show(Some(image));
        if before.is_none() && motion::live(self) {
            motion::opacity(&picture, 0.0);
        }
    }

    pub fn ring(&self, width: CGFloat, selected: bool, animated: bool) {
        let Some(host) = self.layer() else {
            return;
        };
        let accent = NSColor::controlAccentColor();
        let color = if selected {
            accent.CGColor()
        } else {
            accent.colorWithAlphaComponent(0.0).CGColor()
        };
        let before = unsafe { host.presentationLayer() }.and_then(|shown| shown.borderColor());
        host.removeAnimationForKey(&ns(RING_KEY));
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        host.setBorderWidth(width);
        host.setBorderColor(Some(&color));
        CATransaction::commit();
        if animated
            && motion::live(self)
            && let Some(before) = before
        {
            motion::from(&host, "borderColor", RING_KEY, before.as_ref());
        }
    }

    pub fn drag_image(
        &self,
        base: Retained<NSArray<NSDraggingImageComponent>>,
        radius: CGFloat,
    ) -> Retained<NSArray<NSDraggingImageComponent>> {
        let image = self
            .picture()
            .and_then(|picture| unsafe { picture.contents() })
            .and_then(|contents| contents.downcast::<NSImage>().ok());
        let Some(image) = image else {
            return base;
        };
        let frame = self.frame();
        let component = NSDraggingImageComponent::draggingImageComponentWithKey(unsafe {
            NSDraggingImageComponentIconKey
        });
        unsafe { component.setContents(Some(&controls::filled(image, frame.size, radius))) };
        component.setFrame(frame);
        let mut all: Vec<Retained<NSDraggingImageComponent>> = vec![component];
        all.extend(base.iter());
        return NSArray::from_retained_slice(&all);
    }
}
