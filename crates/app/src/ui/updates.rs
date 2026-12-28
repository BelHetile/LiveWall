//! Native update controls. Sparkle owns the schedule and preferences, never the wallpaper engine.

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSControlStateValueOff, NSControlStateValueOn, NSMenuItem, NSSwitch};

use crate::ui::{dialogs, widgets};
use crate::updater;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckAvailability {
    Unavailable,
    Busy,
    Ready,
}

impl CheckAvailability {
    fn new(available: bool, can_check: bool) -> Self {
        match (available, can_check) {
            (false, _) => Self::Unavailable,
            (true, false) => Self::Busy,
            (true, true) => Self::Ready,
        }
    }

    fn note(self) -> Option<&'static str> {
        match self {
            Self::Unavailable => Some("Updates are not configured for this build."),
            Self::Busy => Some("The updater is busy."),
            Self::Ready => None,
        }
    }
}

// Read the updater when a menu opens, not from the wallpaper polling loop.
pub(crate) fn menu_enabled(mtm: MainThreadMarker, item: &NSMenuItem) -> bool {
    let available = updater::available(mtm);
    let status = CheckAvailability::new(available, available && updater::can_check(mtm));
    item.setSubtitle(status.note().map(widgets::ns).as_deref());
    status == CheckAvailability::Ready
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Preferences {
    pub available: bool,
    pub automatic: bool,
}

impl Preferences {
    fn new(available: bool, automatic: bool) -> Self {
        Self { available, automatic: available && automatic }
    }

    pub(super) fn read(mtm: MainThreadMarker) -> Self {
        let available = updater::available(mtm);
        Self::new(available, available && updater::automatically_checks(mtm))
    }

    pub(super) fn apply(self, control: &NSSwitch) {
        control.setEnabled(self.available);
        control.setState(if self.automatic { NSControlStateValueOn } else { NSControlStateValueOff });
    }
}

fn report(result: Result<(), &'static str>) {
    if let Err(message) = result {
        DispatchQueue::main().exec_async(move || dialogs::updater_notice(message));
    }
}

// Revalidate on click; an automatic check may have started since the menu was opened.
pub(crate) fn check(mtm: MainThreadMarker) {
    report(updater::check(mtm));
}

pub(super) fn toggle(mtm: MainThreadMarker, control: &NSSwitch) {
    report(updater::set_automatically_checks(mtm, control.state() == NSControlStateValueOn));
    // If the request fails, restore the actual Sparkle preference instead of displaying a false success.
    Preferences::read(mtm).apply(control);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_configuration_takes_precedence_over_busy_or_ready() {
        for can_check in [false, true] {
            let state = CheckAvailability::new(false, can_check);
            assert_eq!(state, CheckAvailability::Unavailable);
            assert_eq!(state.note(), Some("Updates are not configured for this build."));
        }
        let busy = CheckAvailability::new(true, false);
        assert_eq!(busy, CheckAvailability::Busy);
        assert!(busy.note().is_some());
        assert_eq!(CheckAvailability::new(true, true), CheckAvailability::Ready);
        assert!(CheckAvailability::Ready.note().is_none());
    }

    #[test]
    fn unconfigured_updater_never_presents_enabled_automatic_checks() {
        for automatic in [false, true] {
            assert_eq!(Preferences::new(false, automatic), Preferences { available: false, automatic: false });
            assert_eq!(Preferences::new(true, automatic), Preferences { available: true, automatic });
        }
    }
}
