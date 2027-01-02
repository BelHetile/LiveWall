use objc2::MainThreadMarker;
use serde::de::DeserializeOwned;
use std::sync::atomic::{AtomicI32, Ordering};
const MAX_WIRE: usize = 8 * 1024 * 1024;

#[repr(C)]
struct Buffer {
    bytes: *mut u8,
    length: usize,
}

unsafe extern "C" {
    fn lw_multi_display_free(bytes: *mut u8);
    fn lw_multi_display_snapshot(pid: i32, out: *mut Buffer) -> i32;
    fn lw_window_server_pid() -> i32;
}

fn wire<T: DeserializeOwned>(call: impl FnOnce(*mut Buffer) -> i32) -> Option<T> {
    let mut buffer = Buffer { bytes: std::ptr::null_mut(), length: 0 };
    let result = call(&raw mut buffer);
    let decoded = if result == 1 && !buffer.bytes.is_null() && (1..=MAX_WIRE).contains(&buffer.length) {
        // SAFETY: the native adapter allocated exactly this bounded byte range.
        serde_json::from_slice(unsafe { std::slice::from_raw_parts(buffer.bytes, buffer.length) }).ok()
    } else {
        None
    };
    if !buffer.bytes.is_null() {
        // SAFETY: only the adapter allocates this pointer, and ownership is returned here.
        unsafe { lw_multi_display_free(buffer.bytes) };
    }
    decoded
}
/// Only the real app proves whose session it is, and only with a proof it changes the system picture.
pub(super) fn allowed() -> bool {
    !cfg!(any(test, feature = "test-support"))
        && !crate::staging_active()
        && !crate::update_identity::production_overrides()
}

/// All displays and their desktops. Where the system picture must not be touched the session stays unproven.
pub(super) fn read_multi_display<T: DeserializeOwned>(_mtm: MainThreadMarker) -> Option<T> {
    if cfg!(test) || crate::staging_active() {
        return None;
    }
    let pid = known_server_pid();
    // SAFETY: typed main-thread token, initialized bounded native output.
    wire::<T>(|out| unsafe { lw_multi_display_snapshot(pid, out) })
}

/// No app outlives the `WindowServer`, so one successful lookup is enough. 0 is nobody.
fn known_server_pid() -> i32 {
    static KNOWN: AtomicI32 = AtomicI32::new(0);
    match KNOWN.load(Ordering::Relaxed) {
        0 if allowed() => {
            let pid = unsafe { lw_window_server_pid() };
            KNOWN.store(pid, Ordering::Relaxed);
            pid
        }
        pid => pid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_server_is_found_like_pgrep_finds_it() {
        let found = std::process::Command::new("/usr/bin/pgrep").args(["-x", "WindowServer"]).output().expect("pgrep");
        let expected = String::from_utf8_lossy(&found.stdout).trim().parse().unwrap_or(0);
        assert_eq!(unsafe { lw_window_server_pid() }, expected);
    }
}
