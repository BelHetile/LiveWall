//! The last reading of the displays, shared by the app and the engine. Only events of the system start a reading.
use std::cell::{Cell, RefCell};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_foundation::NSTimer;

use crate::platform::multi_display::{Capture, Observer};
use crate::platform::{cancel_timer, schedule_timer};

/// A display that has just been connected or woken up does not always tell its desktops at once.
const RETRY_SECONDS: [f64; 10] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 30.0, 30.0, 30.0];

#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent states of the app and the screen")]
pub(super) struct InventoryFacts {
    pub staging: bool,
    pub install_reserved: bool,
    pub storage_or_recovery: bool,
    pub stopped: bool,
    pub display_asleep: bool,
    pub screen_locked: bool,
    pub screensaver: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InventoryAction {
    /// The app shows nothing, so it does not look at the displays either.
    #[default]
    Hidden,
    /// Nobody looks at the desktops. They are taken as they were.
    Keep,
    Observe,
}

impl InventoryFacts {
    pub fn action(self) -> InventoryAction {
        if self.staging || self.install_reserved || self.storage_or_recovery || self.stopped {
            InventoryAction::Hidden
        } else if self.display_asleep || self.screen_locked || self.screensaver {
            InventoryAction::Keep
        } else {
            InventoryAction::Observe
        }
    }
}

/// Repeats a reading that failed or was incomplete.
#[derive(Default)]
pub(super) struct Retry {
    tried: usize,
    timer: Option<Retained<NSTimer>>,
}

impl Retry {
    pub fn restart(&mut self) {
        self.tried = 0;
    }

    pub fn arm(&mut self, wanting: bool) {
        cancel_timer(self.timer.take());
        self.timer = self.wait(wanting).map(|seconds| schedule_timer(seconds, false, || super::Event::DisplaysRetry));
    }

    fn wait(&mut self, wanting: bool) -> Option<f64> {
        let seconds = RETRY_SECONDS.get(self.tried).filter(|_| wanting)?;
        self.tried += 1;
        Some(*seconds)
    }
}

#[derive(Default)]
pub(crate) struct SharedDisplayInventory {
    observer: RefCell<Observer>,
    current: RefCell<Option<Capture>>,
    action: Cell<InventoryAction>,
    wanting: Cell<bool>,
    #[cfg(test)]
    shown: RefCell<Vec<crate::platform::multi_display::DisplayObservation>>,
}

impl SharedDisplayInventory {
    /// Reads the displays if the app may look at them now. Returns whether something is different.
    pub(crate) fn refresh(&self, action: InventoryAction, session_lost: bool, mtm: MainThreadMarker) -> bool {
        self.refresh_with(action, session_lost, |observer| observer.capture(mtm))
    }

    fn refresh_with(
        &self,
        action: InventoryAction,
        session_lost: bool,
        read: impl FnOnce(&mut Observer) -> Option<Capture>,
    ) -> bool {
        self.action.set(action);
        self.wanting.set(false);
        if session_lost {
            self.observer.borrow_mut().lose_session();
        }
        match action {
            InventoryAction::Hidden => self.current.take().is_some(),
            InventoryAction::Keep => {
                // Windows stay, but the system picture has to wait for the user to come back.
                self.current.borrow_mut().as_mut().is_some_and(|capture| capture.epoch.take().is_some())
            }
            InventoryAction::Observe => {
                let reading = read(&mut self.observer.borrow_mut());
                self.take(reading)
            }
        }
    }

    /// A reading that failed leaves the last one in place, the app tries again a moment later.
    fn take(&self, reading: Option<Capture>) -> bool {
        self.wanting.set(reading.as_ref().is_none_or(|capture| !capture.complete()));
        let Some(reading) = reading else { return false };
        self.current.replace(Some(reading)) != *self.current.borrow()
    }

    pub(crate) fn hide(&self) -> bool {
        self.refresh_with(InventoryAction::Hidden, true, |_| None)
    }

    /// Whether the last reading failed or left out the desktops of a display.
    pub(crate) fn wanting(&self) -> bool {
        self.wanting.get()
    }

    /// Reads again right before something is done with the desktops. A failed reading is no answer.
    pub(crate) fn capture_current(&self, mtm: MainThreadMarker) -> Option<Capture> {
        if self.action.get() != InventoryAction::Observe {
            return None;
        }
        #[cfg(not(test))]
        let reading = self.observer.borrow_mut().capture(mtm);
        #[cfg(test)]
        let (_, reading) = (
            mtm,
            crate::platform::multi_display::tests::capture(&mut self.observer.borrow_mut(), &self.shown.borrow()),
        );
        if self.take(reading.clone()) {
            crate::app::post(crate::app::Event::DisplaysRetry);
        }
        reading
    }

    pub(crate) fn current(&self) -> Option<Capture> {
        self.current.borrow().clone()
    }

    /// Whether the displays and desktops are still the ones of that reading.
    pub(crate) fn matches_current(&self, expected: &Capture) -> bool {
        self.current.borrow().as_ref().is_some_and(|current| current.revision == expected.revision)
    }

    /// Displays for tests of the engine, read by an observer of its own.
    #[cfg(test)]
    pub(crate) fn show(&self, displays: &[crate::platform::multi_display::DisplayObservation]) {
        self.shown.replace(displays.into());
        self.refresh_with(InventoryAction::Observe, false, |observer| {
            crate::platform::multi_display::tests::capture(observer, displays)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::multi_display::tests::{capture, screen};

    #[test]
    fn the_displays_are_read_only_while_somebody_can_look_at_them() {
        for mask in 0_u8..128 {
            let bit = |index: u8| mask & (1 << index) != 0;
            let facts = InventoryFacts {
                staging: bit(0),
                install_reserved: bit(1),
                storage_or_recovery: bit(2),
                stopped: bit(3),
                display_asleep: bit(4),
                screen_locked: bit(5),
                screensaver: bit(6),
            };
            let expected = match mask {
                0 => InventoryAction::Observe,
                mask if mask & 0b1111 != 0 => InventoryAction::Hidden,
                _ => InventoryAction::Keep,
            };
            assert_eq!(facts.action(), expected, "mask {mask:#09b}");
        }
    }

    #[test]
    fn a_lock_keeps_the_desktops_and_ends_the_session() {
        let shared = SharedDisplayInventory::default();
        assert!(shared.current().is_none());
        let displays = [screen(100, 1, true, &[11, 12])];
        assert!(shared.refresh_with(InventoryAction::Observe, false, |observer| capture(observer, &displays)));
        let before = shared.current().unwrap();
        assert!(!shared.refresh_with(InventoryAction::Observe, false, |observer| capture(observer, &displays)));
        let unread = |_: &mut Observer| panic!("nobody looks at the desktops now");
        assert!(shared.refresh_with(InventoryAction::Keep, true, unread));
        let locked = shared.current().unwrap();
        assert_eq!((locked.revision, locked.epoch), (before.revision, None));
        assert!(shared.matches_current(&before));
        assert!(!shared.refresh_with(InventoryAction::Keep, false, unread));
        assert!(shared.refresh_with(InventoryAction::Observe, false, |observer| capture(observer, &displays)));
        let after = shared.current().unwrap();
        assert_eq!(after.revision, before.revision);
        assert!(after.epoch > before.epoch);
    }

    #[test]
    fn a_failed_reading_is_repeated_and_changes_nothing() {
        let shared = SharedDisplayInventory::default();
        let mut displays = [screen(100, 1, true, &[11]), screen(200, 2, false, &[21])];
        shared.show(&displays);
        let before = shared.current();
        assert!(!shared.wanting());
        assert!(!shared.refresh_with(InventoryAction::Observe, false, |_| None));
        assert!(shared.wanting());
        assert_eq!(shared.current(), before);
        displays[1].topology = None;
        assert!(shared.refresh_with(InventoryAction::Observe, false, |observer| capture(observer, &displays)));
        assert!(shared.wanting(), "one display did not tell its desktops");
        assert!(!shared.matches_current(before.as_ref().unwrap()));
        shared.refresh_with(InventoryAction::Keep, false, |_| None);
        assert!(!shared.wanting(), "the user comes back with an event");
    }

    #[test]
    fn retries_get_rarer_and_end() {
        let mut retry = Retry::default();
        assert_eq!(retry.wait(false), None);
        let waits: Vec<_> = std::iter::from_fn(|| retry.wait(true)).collect();
        assert_eq!(waits, RETRY_SECONDS);
        assert!(waits.is_sorted() && waits.iter().sum::<f64>() < 180.0);
        assert_eq!(retry.wait(true), None);
        retry.restart();
        assert_eq!(retry.wait(true), Some(RETRY_SECONDS[0]), "the next event of the system starts over");
    }

    #[test]
    fn nothing_is_left_after_hiding() {
        let shared = SharedDisplayInventory::default();
        shared.show(&[screen(100, 1, true, &[11])]);
        assert!(shared.hide());
        assert!(shared.current().is_none() && !shared.wanting());
        assert!(!shared.hide());
    }
}
