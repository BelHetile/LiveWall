//! Read-only observed display inventory cache. The existing renderer, native
//! wallpaper/Lock lanes and persisted assignments are independent of this
//! projection. No polling, per-frame query or authority to mutate macOS.
use objc2::MainThreadMarker;

use crate::platform::multi_display::{Capture, Observer};

#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent native observation and session gates")]
pub(super) struct InventoryFacts {
    pub native_profile: bool,
    pub staging: bool,
    pub install_reserved: bool,
    pub storage_or_recovery: bool,
    pub stopped: bool,
    pub display_asleep: bool,
    pub screen_locked: bool,
    pub screensaver: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InventoryAction {
    Hidden,
    Invalidate,
    Observe,
}

impl InventoryFacts {
    pub fn action(self) -> InventoryAction {
        if !self.native_profile || self.staging || self.install_reserved || self.storage_or_recovery || self.stopped {
            InventoryAction::Hidden
        } else if self.display_asleep || self.screen_locked || self.screensaver {
            InventoryAction::Invalidate
        } else {
            InventoryAction::Observe
        }
    }
}

#[derive(Default)]
pub(super) struct DisplayInventoryCache {
    observer: Observer,
    current: Option<Capture>,
}

impl DisplayInventoryCache {
    pub fn refresh(&mut self, action: InventoryAction, continuity_lost: bool, mtm: MainThreadMarker) -> bool {
        self.refresh_with(action, continuity_lost, |observer| observer.capture(mtm))
    }

    fn refresh_with(
        &mut self,
        action: InventoryAction,
        continuity_lost: bool,
        observe: impl FnOnce(&mut Observer) -> Capture,
    ) -> bool {
        let next = match action {
            InventoryAction::Hidden => {
                let _ = self.observer.invalidate();
                None
            }
            InventoryAction::Invalidate => Some(self.observer.invalidate()),
            InventoryAction::Observe => {
                if continuity_lost {
                    let _ = self.observer.invalidate();
                }
                Some(observe(&mut self.observer))
            }
        };
        if self.current == next {
            return false;
        }
        self.current = next;
        true
    }

    /// The UI can only read cached inventory. If a global gate changed
    /// before the native event finished, even an old physical-only witness
    /// cannot appear as current observed topology.
    pub fn visible(&self, action: InventoryAction) -> Option<&Capture> {
        match action {
            InventoryAction::Hidden => None,
            InventoryAction::Invalidate => self.current.as_ref().filter(|capture| {
                capture.epoch.is_none()
                    && capture.revision.is_none()
                    && capture.displays.is_empty()
                    && capture.single_physical_display.is_none()
                    && capture.refusal.is_some()
            }),
            InventoryAction::Observe => self.current.as_ref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::multi_display::{NativeRefusal, SinglePhysicalDisplay};
    use crate::platform::multi_display_planner::{DisplayKey, Geometry};

    fn physical_only() -> Capture {
        // This is a deliberately bounded synthetic projection of the native
        // absent-lock-key refusal, not an actual screen or setter proof.
        Capture {
            epoch: None,
            displays: Vec::new(),
            refusal: Some(NativeRefusal::LockUnverified),
            revision: None,
            single_physical_display: Some(SinglePhysicalDisplay {
                display: DisplayKey::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                display_number: 1,
                geometry: Geometry { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0, scale: 2.0 },
            }),
        }
    }

    #[test]
    fn inventory_gate_exhaustive_never_observes_native_when_isolated_busy_asleep_or_locked() {
        for mask in 0_u16..256 {
            let facts = InventoryFacts {
                native_profile: mask & 1 != 0,
                staging: mask & 2 != 0,
                install_reserved: mask & 4 != 0,
                storage_or_recovery: mask & 8 != 0,
                stopped: mask & 16 != 0,
                display_asleep: mask & 32 != 0,
                screen_locked: mask & 64 != 0,
                screensaver: mask & 128 != 0,
            };
            let expected = if mask & 1 == 0 || mask & (2 | 4 | 8 | 16) != 0 {
                InventoryAction::Hidden
            } else if mask & (32 | 64 | 128) != 0 {
                InventoryAction::Invalidate
            } else {
                InventoryAction::Observe
            };
            assert_eq!(facts.action(), expected, "mask {mask:#010b}");
        }
    }

    #[test]
    fn actual_storage_hold_hides_snapshot_until_fresh_resume_observation() {
        let mut cache = DisplayInventoryCache::default();
        let normal = InventoryFacts { native_profile: true, ..InventoryFacts::default() };
        let held = InventoryFacts { storage_or_recovery: true, ..normal };
        let first = physical_only();
        let mut next = first.clone();
        next.single_physical_display.as_mut().unwrap().geometry.width = 1600.0;
        assert!(cache.refresh_with(normal.action(), false, |_| first.clone()));
        assert_eq!(cache.visible(normal.action()), Some(&first));
        assert!(cache.visible(held.action()).is_none());
        assert!(cache.refresh_with(held.action(), true, |_| panic!("no native query during storage hold")));
        assert!(cache.visible(normal.action()).is_none(), "old snapshot cannot reappear when hold releases");
        assert!(cache.refresh_with(normal.action(), false, |_| next.clone()));
        assert_eq!(cache.visible(normal.action()), Some(&next));
    }

    #[test]
    fn cache_invalidation_hides_stale_physical_proof_and_unchanged_observation_is_not_republished() {
        let mut cache = DisplayInventoryCache::default();
        let physical = physical_only();
        let calls = std::cell::Cell::new(0);
        let observe = |_: &mut Observer| {
            calls.set(calls.get() + 1);
            physical.clone()
        };
        assert!(cache.visible(InventoryAction::Observe).is_none());
        assert!(cache.refresh_with(InventoryAction::Observe, false, observe));
        assert_eq!(calls.get(), 1);
        assert_eq!(cache.visible(InventoryAction::Observe), Some(&physical));
        assert!(cache.visible(InventoryAction::Hidden).is_none());
        assert!(cache.visible(InventoryAction::Invalidate).is_none());
        assert!(!cache.refresh_with(InventoryAction::Observe, false, observe));
        assert_eq!(calls.get(), 2);

        let refuse_native = |_: &mut Observer| -> Capture { panic!("native read while held/invalid") };
        assert!(cache.refresh_with(InventoryAction::Invalidate, true, refuse_native));
        assert_eq!(
            cache.visible(InventoryAction::Invalidate).unwrap().refusal,
            Some(NativeRefusal::AuthorityUnverified)
        );
        assert!(cache.visible(InventoryAction::Invalidate).unwrap().single_physical_display.is_none());
        assert!(!cache.refresh_with(InventoryAction::Invalidate, false, refuse_native));
        assert!(cache.refresh_with(InventoryAction::Hidden, false, refuse_native));
        assert!(cache.visible(InventoryAction::Observe).is_none());
        assert!(!cache.refresh_with(InventoryAction::Hidden, true, refuse_native));
        assert_eq!(calls.get(), 2);
        assert!(cache.refresh_with(InventoryAction::Observe, false, observe));
        assert_eq!(calls.get(), 3);
        assert_eq!(cache.visible(InventoryAction::Observe), Some(&physical));
    }
}
