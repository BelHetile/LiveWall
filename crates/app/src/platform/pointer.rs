use std::ptr::NonNull;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSWindow};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::CGEvent;

use crate::app::{Event, post};
use crate::platform::detect;

// Counted from the top left corner of the main screen.
pub fn location() -> Option<CGPoint> {
    if crate::staging_active() {
        return None;
    }
    return Some(CGEvent::location(Some(&*CGEvent::new(None)?)));
}

pub fn is_down() -> bool {
    if crate::staging_active() {
        return false;
    }
    return NSEvent::pressedMouseButtons() & 1 != 0;
}

// The system knows which window would get a click: clear ones and ones that let the mouse through are not it.
fn over_desktop(mtm: MainThreadMarker) -> bool {
    let number = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(NSEvent::mouseLocation(), 0, mtm);
    let window = u32::try_from(number).ok().filter(|number| *number > 0);
    return window.and_then(detect::layer).is_none_or(|layer| layer < 0);
}

// Tells about presses on the desktop, which belong to Finder. Presses on other windows are theirs alone.
pub struct Watch {
    monitor: Option<Retained<AnyObject>>,
}

impl Watch {
    pub fn start() -> Self {
        if crate::staging_active() {
            return Self { monitor: None };
        }
        let told = RcBlock::new(|event: NonNull<NSEvent>| {
            let pressed = unsafe { event.as_ref() }.r#type() == NSEventType::LeftMouseDown;
            if !pressed {
                post(Event::Pressed(false));
            } else if MainThreadMarker::new().is_some_and(over_desktop) {
                post(Event::Pressed(true));
            }
        });
        let mask = NSEventMask::LeftMouseDown | NSEventMask::LeftMouseUp;
        return Self { monitor: NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &told) };
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(monitor) = &self.monitor {
            unsafe { NSEvent::removeMonitor(monitor) };
        }
    }
}
