use objc2::MainThreadMarker;
use serde::de::DeserializeOwned;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
const MAX_WIRE: usize = 8 * 1024 * 1024;

#[repr(C)]
struct Buffer {
    bytes: *mut u8,
    length: usize,
}

unsafe extern "C" {
    fn lw_multi_display_free(bytes: *mut u8);
    fn lw_multi_display_snapshot(pid: i32, out: *mut Buffer) -> i32;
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
fn allowed() -> bool {
    !cfg!(any(test, feature = "test-support"))
        && !crate::staging_active()
        && !crate::update_identity::production_overrides()
}

fn server_pid() -> Option<i32> {
    if !allowed() {
        return None;
    }
    let mut child = Command::new("/usr/bin/pgrep")
        .args(["-x", "WindowServer"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < Duration::from_millis(250) => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut bytes = Vec::new();
    child.stdout.take()?.take(32).read_to_end(&mut bytes).ok()?;
    parse_pid(&bytes)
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
        0 => {
            let pid = server_pid().unwrap_or(0);
            KNOWN.store(pid, Ordering::Relaxed);
            pid
        }
        pid => pid,
    }
}

fn parse_pid(bytes: &[u8]) -> Option<i32> {
    let value = std::str::from_utf8(bytes).ok()?.strip_suffix('\n')?;
    if value.is_empty() || value.len() > 10 || value.starts_with('0') || !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|pid| *pid > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_lookup_requires_exact_single_positive_pid() {
        assert_eq!(parse_pid(b"42\n"), Some(42));
        for invalid in [b"".as_slice(), b"0\n", b"01\n", b"42", b"42\n43\n", b"-42\n", b"99999999999\n"] {
            assert_eq!(parse_pid(invalid), None);
        }
    }
}
