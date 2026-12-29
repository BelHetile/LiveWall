use std::ptr::NonNull;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue};
use objc2_quartz_core::CALayer;

use crate::app::{Event, post};
use crate::tint::{Tint, TintView};

pub fn desktop_icon_level() -> Option<i64> {
    if crate::staging_active() {
        return None;
    }
    Some(i64::from(CGWindowLevelForKey(CGWindowLevelKey::DesktopIconWindowLevelKey)) - 1)
}

pub struct WallpaperWindow {
    window: Retained<NSWindow>,
    view: Retained<NSView>,
    root: Retained<CALayer>,
    tint: Retained<TintView>,
    occlusion: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl WallpaperWindow {
    pub fn create(mtm: MainThreadMarker, frame: CGRect, can_join_all: bool) -> Option<Self> {
        // Defense in depth: no allocation/ordering/desktop-level window in
        // a validated staging process even if a future caller bypasses Engine.
        let level = desktop_icon_level()?;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setLevel(isize::try_from(level).unwrap_or(0));
        let mut behavior = NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary;
        if can_join_all {
            behavior |= NSWindowCollectionBehavior::CanJoinAllSpaces;
        }
        window.setCollectionBehavior(behavior);
        window.setIgnoresMouseEvents(true);
        window.setHasShadow(false);
        window.setOpaque(true);
        window.setBackgroundColor(Some(&NSColor::blackColor()));
        window.setCanHide(false);
        window.setExcludedFromWindowsMenu(true);
        unsafe { window.setReleasedWhenClosed(false) };

        let view = NSView::initWithFrame(NSView::alloc(mtm), CGRect::new(CGPoint::ZERO, frame.size));
        view.setWantsLayer(true);
        let root = view.layer().unwrap_or_else(CALayer::layer);
        root.setMasksToBounds(true);
        // Keep the tint outside the media subtree: transitions and WKWebView replacement
        // can reorder its children, but must never move them above the tint.
        let container = NSView::initWithFrame(NSView::alloc(mtm), view.frame());
        container.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.addSubview(&view);
        let tint = TintView::attach(mtm, &container);
        window.setContentView(Some(&container));

        let block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::OcclusionChanged);
        });
        let occlusion = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidChangeOcclusionStateNotification),
                Some(AsRef::<AnyObject>::as_ref(&*window)),
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };

        return Some(Self { window, view, root, tint, occlusion });
    }

    pub fn show(&self) {
        self.window.orderFrontRegardless();
    }

    pub fn set_tint(&self, style: Tint) {
        self.tint.set_style(style);
    }

    pub fn view(&self) -> &NSView {
        return &self.view;
    }

    pub fn root(&self) -> &CALayer {
        return &self.root;
    }

    pub fn window_number(&self) -> u32 {
        return u32::try_from(self.window.windowNumber()).unwrap_or(0);
    }

    pub(super) fn matches_display(
        &self,
        mtm: MainThreadMarker,
        id: u32,
        physical: &str,
        frame: CGRect,
        scale: f64,
    ) -> bool {
        if crate::staging_active() || self.window.frame() != frame {
            return false;
        }
        let Some(screen) = self.window.screen() else {
            return false;
        };
        let description = screen.deviceDescription();
        let actual =
            description.objectForKey(&objc2_foundation::NSString::from_str("NSScreenNumber")).and_then(|value| {
                value.downcast_ref::<objc2_foundation::NSNumber>().map(objc2_foundation::NSNumber::unsignedIntValue)
            });
        actual == Some(id)
            && screen.frame() == frame
            && screen.backingScaleFactor().to_bits() == scale.to_bits()
            && super::display::lease_uuid(mtm, id).is_some_and(|uuid| uuid.eq_ignore_ascii_case(physical))
    }

    pub fn is_on_active_space(&self) -> bool {
        return self.window.isOnActiveSpace();
    }

    pub fn occluded(&self) -> bool {
        return !self.window.occlusionState().contains(NSWindowOcclusionState::Visible);
    }

    pub fn set_frame(&self, frame: CGRect) {
        self.window.setFrame_display(frame, false);
    }

    pub fn close(&self) {
        self.window.close();
    }
}

impl Drop for WallpaperWindow {
    fn drop(&mut self) {
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(AsRef::<AnyObject>::as_ref(&*self.occlusion));
        }
    }
}
