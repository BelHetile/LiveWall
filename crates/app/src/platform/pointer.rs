use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID, CGMouseButton};

use crate::platform::detect;

#[derive(Default)]
pub struct Pointer {
    down: bool,
    ours: bool,
}

impl Pointer {
    // Clicks on windows above the desktop belong to them, so a press counts only where it began on the desktop.
    pub fn read(&mut self) -> Option<(CGPoint, bool)> {
        let point = CGEvent::location(Some(&*CGEvent::new(None)?));
        let down = CGEventSource::button_state(CGEventSourceStateID::CombinedSessionState, CGMouseButton::Left);
        if down && !self.down {
            self.ours = detect::desktop_at(point);
        }
        self.down = down;
        return Some((point, down && self.ours));
    }
}
