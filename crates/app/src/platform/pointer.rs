use std::cell::Cell;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSWindow};
use objc2_core_foundation::CGPoint;

use crate::app::{Event, post};
use crate::platform::detect;

const MOVE_INTERVAL: Duration = Duration::from_millis(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    Move,
    Down,
    Drag,
    Up,
}

#[derive(Debug, Clone, Copy)]
pub struct PointerEvent {
    pub kind: PointerKind,
    pub location: CGPoint,
}

pub struct PointerMonitor {
    token: Retained<AnyObject>,
}

impl PointerMonitor {
    pub fn start(mtm: MainThreadMarker) -> Option<Self> {
        let last_move = Cell::new(None::<Instant>);
        let pressed = Cell::new(false);
        let block = RcBlock::new(move |event: NonNull<NSEvent>| {
            let kind = match unsafe { event.as_ref() }.r#type() {
                NSEventType::LeftMouseDown => PointerKind::Down,
                NSEventType::LeftMouseUp => PointerKind::Up,
                NSEventType::LeftMouseDragged if pressed.get() => PointerKind::Drag,
                _ => PointerKind::Move,
            };
            let location = NSEvent::mouseLocation();
            match kind {
                PointerKind::Down => {
                    if !over_desktop(mtm, location) {
                        return;
                    }
                    pressed.set(true);
                }
                PointerKind::Up => {
                    if !pressed.replace(false) {
                        return;
                    }
                }
                PointerKind::Move | PointerKind::Drag => {
                    let now = Instant::now();
                    if last_move
                        .get()
                        .is_some_and(|last| now.duration_since(last) < MOVE_INTERVAL)
                    {
                        return;
                    }
                    last_move.set(Some(now));
                }
            }
            post(Event::Pointer(PointerEvent { kind, location }));
        });
        let mask = NSEventMask::MouseMoved
            | NSEventMask::LeftMouseDown
            | NSEventMask::LeftMouseDragged
            | NSEventMask::LeftMouseUp;
        let token = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block)?;
        return Some(Self { token });
    }
}

impl Drop for PointerMonitor {
    fn drop(&mut self) {
        unsafe { NSEvent::removeMonitor(&self.token) };
    }
}

fn over_desktop(mtm: MainThreadMarker, location: CGPoint) -> bool {
    let number = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(location, 0, mtm);
    return u32::try_from(number)
        .ok()
        .and_then(detect::window_layer)
        .is_some_and(|layer| layer < 0);
}
