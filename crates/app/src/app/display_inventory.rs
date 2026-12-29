//! Read-only observed display inventory cache. The existing renderer, native
//! wallpaper/Lock lanes and persisted assignments are independent of this
//! projection. No polling, per-frame query or authority to mutate macOS.
use std::cell::{Cell, RefCell};

use objc2::MainThreadMarker;

use crate::platform::multi_display::{Capture, Observer};

#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent native observation and session gates")]
pub(super) struct InventoryFacts {
    pub native_profile: bool,
    pub qa_profile: bool,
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
    #[default]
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

    /// The pre-existing isolated test-support live-only lane is separately
    /// eligible, never native inventory or production setter authority. Engine
    /// independently verifies the exact temporary owner/profile/socket.
    pub fn qa_live_allowed(self) -> bool {
        self.qa_profile
            && !self.native_profile
            && !self.staging
            && !self.install_reserved
            && !self.storage_or_recovery
            && !self.stopped
            && !self.display_asleep
            && !self.screen_locked
            && !self.screensaver
    }
}

#[derive(Default)]
struct DisplayInventoryCache {
    observer: Observer,
    current: Option<Capture>,
}

impl DisplayInventoryCache {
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
    fn visible(&self, action: InventoryAction) -> Option<&Capture> {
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

/// App and Engine hold the same main-thread Rc. There is one actual
/// Observer/continuity stream, never a renderer-local second native query
/// authority. Reentrant borrow failure marks an independent invalidation bit
/// before returning; no stale projection or native capability escapes.
#[derive(Default)]
pub(crate) struct SharedDisplayInventory {
    cache: RefCell<DisplayInventoryCache>,
    action: Cell<InventoryAction>,
    qa_live: Cell<bool>,
    pending_invalidation: Cell<bool>,
}

impl SharedDisplayInventory {
    pub(crate) fn refresh(
        &self,
        action: InventoryAction,
        qa_live: bool,
        continuity_lost: bool,
        mtm: MainThreadMarker,
    ) -> bool {
        self.refresh_policy_with(action, qa_live, continuity_lost, |observer| observer.capture(mtm))
    }

    fn refresh_policy_with(
        &self,
        action: InventoryAction,
        qa_live: bool,
        continuity_lost: bool,
        observe: impl FnOnce(&mut Observer) -> Capture,
    ) -> bool {
        // Set the gates BEFORE borrowing the cache, even if a nested native
        // read currently holds the Observer. Only App changes this policy.
        let action_changed = self.action.replace(action) != action;
        let qa_live = qa_live && action == InventoryAction::Hidden;
        let qa_changed = self.qa_live.replace(qa_live) != qa_live;
        let changed = self.refresh_current_with(action, continuity_lost, observe);
        action_changed || qa_changed || changed
    }

    fn refresh_current_with(
        &self,
        action: InventoryAction,
        continuity_lost: bool,
        observe: impl FnOnce(&mut Observer) -> Capture,
    ) -> bool {
        if self.action.get() != action {
            self.pending_invalidation.set(true);
            return true;
        }
        let Ok(mut cache) = self.cache.try_borrow_mut() else {
            self.pending_invalidation.set(true);
            return true;
        };
        let pending = self.pending_invalidation.replace(false);
        let changed = cache.refresh_with(action, continuity_lost || pending, observe);
        // A reentrant policy change or cached getter while the read was in
        // progress cannot bless the old result. A fresh allowed observation
        // must reacquire continuity after the pending invalidation.
        if self.action.get() != action {
            self.pending_invalidation.set(true);
        }
        changed || pending || self.pending_invalidation.get()
    }

    /// Synchronous no-native hide before a recovery/migration/install gate
    /// or after final shutdown. It remains hidden until App admits refresh.
    pub(crate) fn hide(&self) -> bool {
        self.refresh_policy_with(InventoryAction::Hidden, false, true, |_| {
            unreachable!("hidden cache does not observe")
        })
    }

    /// `NativeGate`'s fresh pre-install/post-decode revalidation. The only
    /// current policy that can ask the Observer is Observe; no renderer may
    /// change policy, and this is not called per frame or by a UI getter.
    pub(crate) fn capture_current(&self, mtm: MainThreadMarker) -> Option<Capture> {
        if self.action.get() != InventoryAction::Observe {
            return None;
        }
        let changed = self.refresh_current_with(InventoryAction::Observe, false, |observer| observer.capture(mtm));
        if changed {
            crate::ui::changed();
        }
        self.current()
    }

    /// Cached current snapshot shared by both App and Engine. No native read.
    pub(crate) fn current(&self) -> Option<Capture> {
        self.visible(self.action.get())
    }

    pub(super) fn visible(&self, action: InventoryAction) -> Option<Capture> {
        if self.action.get() != action || self.pending_invalidation.get() {
            return None;
        }
        let Ok(cache) = self.cache.try_borrow() else {
            self.pending_invalidation.set(true);
            return None;
        };
        cache.visible(action).cloned()
    }

    /// Cached-only exact authority comparison for renderer lifecycle and
    /// status. Never clone the inventory, query macOS, or permit a pending
    /// reentrant invalidation to bless an old accepted planner.
    pub(crate) fn matches_current(&self, expected: &Capture) -> bool {
        if self.action.get() != InventoryAction::Observe || self.pending_invalidation.get() {
            return false;
        }
        let Ok(cache) = self.cache.try_borrow() else {
            self.pending_invalidation.set(true);
            return false;
        };
        cache.visible(InventoryAction::Observe) == Some(expected)
            && self.action.get() == InventoryAction::Observe
            && !self.pending_invalidation.get()
    }

    /// Retiring stale planner generations also invalidates shared continuity
    /// so a later exact observation reacquires a fresh epoch. No native read.
    pub(crate) fn mark_render_invalidation(&self) {
        self.pending_invalidation.set(true);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn qa_live_allowed(&self) -> bool {
        if self.action.get() != InventoryAction::Hidden || !self.qa_live.get() || self.pending_invalidation.get() {
            return false;
        }
        if self.cache.try_borrow().is_err() {
            self.pending_invalidation.set(true);
            return false;
        }
        true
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
        for mask in 0_u16..512 {
            let facts = InventoryFacts {
                native_profile: mask & 1 != 0,
                qa_profile: mask & 256 != 0,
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
            assert_eq!(facts.action(), expected, "mask {mask:#011b}");
            assert_eq!(facts.qa_live_allowed(), mask == 256, "QA gate mask {mask:#011b}");
        }
    }

    #[test]
    fn shared_reentry_or_policy_change_never_reuses_previous_capture_or_qa_capability() {
        let shared = SharedDisplayInventory::default();
        let physical = physical_only();
        let forbidden = |_: &mut Observer| -> Capture { panic!("native read while held") };
        assert!(shared.current().is_none());
        assert!(!shared.qa_live_allowed());
        assert!(shared.refresh_policy_with(InventoryAction::Hidden, true, false, forbidden));
        assert!(shared.qa_live_allowed());
        {
            let _borrow = shared.cache.borrow_mut();
            assert!(!shared.qa_live_allowed());
            assert!(shared.pending_invalidation.get());
            assert!(shared.current().is_none());
        }
        assert!(!shared.qa_live_allowed());
        assert!(shared.refresh_policy_with(InventoryAction::Hidden, true, false, forbidden));
        assert!(shared.qa_live_allowed());
        assert!(shared.refresh_policy_with(InventoryAction::Observe, false, false, |_| physical.clone()));
        assert_eq!(shared.current(), Some(physical.clone()));
        assert!(shared.matches_current(&physical));
        assert!(!shared.qa_live_allowed());
        // A native read can receive a nested session/hold invalidation. It
        // must not publish the stale capture to renderer/UI on return.
        assert!(shared.refresh_current_with(InventoryAction::Observe, false, |_| {
            assert!(shared.hide());
            assert!(shared.current().is_none());
            physical.clone()
        }));
        assert_eq!(shared.action.get(), InventoryAction::Hidden);
        assert!(shared.pending_invalidation.get());
        assert!(shared.current().is_none());
        assert!(!shared.qa_live_allowed());
        assert!(shared.refresh_policy_with(InventoryAction::Observe, false, false, |_| physical.clone()));
        assert!(!shared.pending_invalidation.get());
        assert!(shared.matches_current(&physical));
        shared.mark_render_invalidation();
        assert!(!shared.matches_current(&physical));
        assert!(shared.current().is_none());
        assert!(shared.refresh_policy_with(InventoryAction::Observe, false, false, |_| physical.clone()));
        assert!(shared.matches_current(&physical));
        assert_eq!(shared.current(), Some(physical));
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
