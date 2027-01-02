//! `IOKit` power-source changes, independent of the user's macOS Low Power Mode setting.
use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::MainThreadMarker;
use objc2_core_foundation::{CFRetained, CFRunLoop, CFRunLoopSource, CFString, CFType, kCFRunLoopCommonModes};

use crate::app::{Event, post};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> Option<NonNull<CFType>>;
    fn IOPSGetProvidingPowerSourceType(snapshot: &CFType) -> Option<NonNull<CFString>>;
    fn IOPSCreateLimitedPowerNotification(
        callback: extern "C" fn(*mut c_void),
        context: *mut c_void,
    ) -> Option<NonNull<CFRunLoopSource>>;
}

pub fn limited() -> bool {
    if crate::staging_active() {
        return true; // conservative synthetic fixture, not physical telemetry
    }
    // UPS, a battery, or an unavailable reading all use the conservative target.
    let Some(snapshot) = (unsafe { IOPSCopyPowerSourcesInfo().map(|ptr| CFRetained::from_raw(ptr)) }) else {
        return true;
    };
    return unsafe {
        IOPSGetProvidingPowerSourceType(&snapshot).is_none_or(|value| value.as_ref().to_string() != "AC Power")
    };
}

extern "C" fn changed(_context: *mut c_void) {
    post(Event::PowerSourceChanged);
}

pub struct PowerObserver(Option<CFRetained<CFRunLoopSource>>);

impl PowerObserver {
    pub(crate) const fn disabled() -> Self {
        Self(None)
    }

    pub fn install(_mtm: MainThreadMarker) -> Self {
        if crate::staging_active() {
            return Self::disabled();
        }
        // Specifically subscribe to limited/unlimited changes, not periodic battery percentage updates.
        let source = unsafe {
            IOPSCreateLimitedPowerNotification(changed, std::ptr::null_mut()).map(|ptr| CFRetained::from_raw(ptr))
        };
        if let (Some(source), Some(run_loop)) = (&source, CFRunLoop::main()) {
            run_loop.add_source(Some(source), unsafe { kCFRunLoopCommonModes });
        } else {
            tracing::warn!("power-source notifications unavailable; recheck on wake and low-power changes");
        }
        Self(source)
    }
}

impl Drop for PowerObserver {
    fn drop(&mut self) {
        if let Some(source) = &self.0 {
            source.invalidate();
        }
    }
}
