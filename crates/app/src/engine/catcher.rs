use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSPanel, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect};

use crate::app::{Event, post};
use crate::engine::window::desktop_icon_level;

// Above the icons of the desktop and below every other window.
const LEVEL_ABOVE_WALLPAPER: i64 = 2;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct CatcherView;

    impl CatcherView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            post(Event::Pressed(true));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            post(Event::Pressed(false));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {}

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
    }
);

// An invisible window over the part of a scene that answers to the mouse. Without it Finder would select icons and
// macOS would move the windows away while a widget is dragged.
pub struct Catcher {
    panel: Retained<NSPanel>,
    place: Cell<Option<CGRect>>,
}

impl Catcher {
    pub fn new(mtm: MainThreadMarker) -> Option<Self> {
        let level = desktop_icon_level()?;
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            CGRect::ZERO,
            style,
            NSBackingStoreType::Buffered,
            true,
        );
        panel.setLevel(isize::try_from(level + LEVEL_ABOVE_WALLPAPER).unwrap_or(0));
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setCanHide(false);
        panel.setHidesOnDeactivate(false);
        panel.setExcludedFromWindowsMenu(true);
        unsafe { panel.setReleasedWhenClosed(false) };
        let view = CatcherView::alloc(mtm).set_ivars(());
        let view: Retained<CatcherView> = unsafe { msg_send![super(view), init] };
        panel.setContentView(Some(&view));
        // Said out loud, this makes a clear window take clicks as well.
        panel.setIgnoresMouseEvents(false);
        return Some(Self { panel, place: Cell::new(None) });
    }

    pub fn cover(&self, place: Option<CGRect>) {
        if place == self.place.replace(place) {
            return;
        }
        match place {
            Some(place) => {
                self.panel.setFrame_display(place, false);
                self.panel.orderFrontRegardless();
            }
            None => self.panel.orderOut(None),
        }
    }
}

impl Drop for Catcher {
    fn drop(&mut self) {
        self.panel.close();
    }
}

// Fractions of a picture counted from its top left corner, as a place on a screen that AppKit counts from the bottom.
pub fn on_screen([left, top, right, bottom]: [f32; 4], corner: CGPoint, size: (f64, f64), screen: CGRect) -> CGRect {
    let across = |part: f32| (corner.x + f64::from(part) * size.0).clamp(0.0, screen.size.width);
    let down = |part: f32| (corner.y + f64::from(part) * size.1).clamp(0.0, screen.size.height);
    let (left, right, top, bottom) = (across(left), across(right), down(top), down(bottom));
    let mut place = screen;
    place.origin.x += left;
    place.origin.y += screen.size.height - bottom;
    (place.size.width, place.size.height) = ((right - left).max(0.0), (bottom - top).max(0.0));
    return place;
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::CGSize;

    use super::*;

    #[test]
    fn a_grip_lands_where_the_scene_shows_it() {
        let screen = CGRect::new(CGPoint::new(100.0, 50.0), CGSize::new(1600.0, 1000.0));
        let corner = CGPoint::new(-88.0, 0.0);
        let place = on_screen([0.5, 0.1, 0.6, 0.2], corner, (1776.0, 1000.0), screen);
        assert!((place.origin.x - 900.0).abs() < 0.01 && (place.origin.y - 850.0).abs() < 0.01, "{place:?}");
        assert!((place.size.width - 177.6).abs() < 0.01 && (place.size.height - 100.0).abs() < 0.01, "{place:?}");
        let cut = on_screen([-0.5, 0.9, 0.1, 1.5], corner, (1776.0, 1000.0), screen);
        assert_eq!((cut.origin.x, cut.origin.y), (100.0, 50.0), "nothing leaves the screen");
    }
}
