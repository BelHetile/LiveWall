use std::cell::{Cell, OnceCell};

use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSButton, NSEvent, NSResponder, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_foundation::{NSObject, NSObjectProtocol};

#[derive(Default)]
pub struct CornerIvars {
    button: OnceCell<Retained<NSButton>>,
    pinned: Cell<bool>,
    inside: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CornerIvars]
    pub struct Corner;

    unsafe impl NSObjectProtocol for Corner {}

    impl Corner {
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for area in self.trackingAreas() {
                self.removeTrackingArea(&area);
            }
            let inside = self.under_mouse();
            let mut options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInActiveApp
                | NSTrackingAreaOptions::InVisibleRect;
            if inside {
                options |= NSTrackingAreaOptions::AssumeInside;
            }
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    CGRect::ZERO,
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            self.enter(inside);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.enter(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.enter(false);
        }
    }
);

impl Corner {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let corner = Self::alloc(mtm).set_ivars(CornerIvars::default());
        let corner: Retained<Self> = unsafe { msg_send![super(corner), init] };
        corner.setClipsToBounds(true);
        return corner;
    }

    pub fn attach(&self, button: &Retained<NSButton>, to: &NSView, inset: CGFloat) {
        button.setTranslatesAutoresizingMaskIntoConstraints(false);
        button.setHidden(true);
        self.addSubview(button);
        button
            .topAnchor()
            .constraintEqualToAnchor_constant(&to.topAnchor(), inset)
            .setActive(true);
        button
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&to.trailingAnchor(), -inset)
            .setActive(true);
        let _ = self.ivars().button.set(button.clone());
    }

    pub fn button(&self) -> Option<&Retained<NSButton>> {
        return self.ivars().button.get();
    }

    pub fn pin(&self, pinned: bool) {
        self.ivars().pinned.set(pinned);
        self.enter(self.ivars().inside.get());
    }

    fn enter(&self, inside: bool) {
        let ivars = self.ivars();
        ivars.inside.set(inside);
        if let Some(button) = ivars.button.get() {
            button.setHidden(!inside && !ivars.pinned.get());
        }
    }

    fn under_mouse(&self) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        let point = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
        return NSApplication::sharedApplication(self.mtm()).isActive()
            && self.mouse_inRect(point, self.visibleRect());
    }
}
