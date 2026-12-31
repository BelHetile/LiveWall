//! Exact, limited current single-screen native default Space public route.
//! No generic empty UUID, fallback, private or Lock assignment authority.
use std::ffi::CString;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::UNIX_EPOCH;
use std::time::{Duration, Instant};

use base64::Engine as _;
use objc2::MainThreadMarker;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

const MAX_WIRE: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsoleSet {
    present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuiEpoch {
    login: u32,
    user: u32,
    console: ConsoleSet,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerEpoch {
    pid: u32,
    start_seconds: i64,
    start_microseconds: u32,
}

/// The positive numeric Space is observational only. This typed epoch never
/// becomes a fabricated string UUID or a token for the private setter.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DefaultAuthority {
    boot: String,
    gui: GuiEpoch,
    windowserver: ServerEpoch,
    pub display_number: u32,
    pub physical_display: String,
    pub space_number: u64,
}

impl DefaultAuthority {
    pub(crate) fn valid(&self) -> bool {
        let uuid = |value: &str| Uuid::parse_str(value).is_ok_and(|value| !value.is_nil());
        uuid(&self.boot)
            && uuid(&self.physical_display)
            && self.gui.login != 0
            && self.gui.login != u32::MAX
            && self.gui.user > 0
            && self.gui.console.present == self.gui.console.value.is_some()
            && self.windowserver.pid > 0
            && self.windowserver.pid <= i32::MAX.unsigned_abs()
            && self.windowserver.start_seconds > 0
            && self.windowserver.start_microseconds < 1_000_000
            && self.display_number > 0
            && self.space_number > 0
            && self.space_number <= i64::MAX.unsigned_abs()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stamp {
    pub path: String,
    device: u64,
    inode: u64,
    size: u64,
    mtime_s: i64,
    mtime_ns: i64,
    ctime_s: i64,
    ctime_ns: i64,
    birth_s: i64,
    birth_ns: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceProof {
    pub stamp: Stamp,
    sha256: String,
    kind: String,
}

fn lowercase_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn effective_uid() -> u32 {
    // SAFETY: getter has no parameters or side effects.
    unsafe { libc::geteuid() }
}

impl Stamp {
    fn valid(&self) -> bool {
        Path::new(&self.path).is_absolute()
            && !self.path.contains('\0')
            && self.inode != 0
            && (1..=64 * 1024 * 1024).contains(&self.size)
            && [self.mtime_ns, self.ctime_ns, self.birth_ns].iter().all(|&n| (0..1_000_000_000).contains(&n))
    }

    pub(crate) fn capture(path: &str) -> Option<Self> {
        if !allowed() {
            return None;
        }
        let named = Path::new(path);
        let meta = std::fs::symlink_metadata(named).ok()?;
        if !meta.is_file()
            || meta.uid() != effective_uid()
            || meta.nlink() != 1
            || named.canonicalize().ok()?.as_path() != named
        {
            return None;
        }
        let birth = meta.created().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let stamp = Self {
            path: path.to_owned(),
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mtime_s: meta.mtime(),
            mtime_ns: meta.mtime_nsec(),
            ctime_s: meta.ctime(),
            ctime_ns: meta.ctime_nsec(),
            birth_s: i64::try_from(birth.as_secs()).ok()?,
            birth_ns: i64::from(birth.subsec_nanos()),
        };
        stamp.valid().then_some(stamp)
    }

    pub(crate) fn current(&self) -> bool {
        Self::capture(&self.path).as_ref() == Some(self)
    }
}

impl SourceProof {
    pub(crate) fn path(&self) -> &str {
        &self.stamp.path
    }
    pub(crate) fn valid(&self) -> bool {
        self.stamp.valid() && lowercase_hex(&self.sha256, 64) && matches!(self.kind.as_str(), "png" | "jpeg")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Number {
    kind: String,
    bits: String,
}

impl Number {
    fn black(&self) -> bool {
        match self.kind.as_str() {
            "integer" => self.bits == "0",
            "real" => matches!(self.bits.as_str(), "0000000000000000" | "8000000000000000"),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeConfig {
    image_path: String,
    change_path: String,
    new_change_path: String,
    placement: String,
    background: [Number; 3],
}

impl NativeConfig {
    fn valid(&self, source: &SourceProof) -> bool {
        let parent = Path::new(source.path()).parent().and_then(Path::to_str);
        self.image_path == source.path()
            && parent == Some(self.change_path.as_str())
            && self.change_path == self.new_change_path
            && self.placement == "Crop"
            && self.background.iter().all(Number::black)
    }
}

/// Exact semantic comparison uses profile/component bits, not archive byte
/// ordering. The archive is securely decoded and independently compared to
/// this representation by the native setter, never used blindly.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    scaling: u8,
    clipping: bool,
    profile: String,
    components: Vec<String>,
    model: i64,
    archive: String,
}

impl PartialEq for Options {
    fn eq(&self, other: &Self) -> bool {
        self.scaling == other.scaling
            && self.clipping == other.clipping
            && self.profile == other.profile
            && self.components == other.components
            && self.model == other.model
    }
}
impl Eq for Options {}

impl Options {
    fn valid(&self) -> bool {
        self.scaling == 3
            && self.clipping
            && !self.profile.is_empty()
            && self.profile.len() <= 2 * 1024 * 1024
            && !self.archive.is_empty()
            && self.archive.len() <= 2 * 1024 * 1024
            && self.model == 1 // NSColorSpaceModelRGB
            && self.components.len() == 4
            && self.components.iter().enumerate().all(|(index, value)| {
                lowercase_hex(value,16) && u64::from_str_radix(value,16).is_ok_and(|bits| {
                    let n=f64::from_bits(bits);
                    n.is_finite() && (n-if index==3 {1.0} else {0.0}).abs()<1e-8
                })
            })
            && base64::engine::general_purpose::STANDARD.decode(&self.profile).is_ok_and(|bytes| !bytes.is_empty() && bytes.len()<=1024*1024)
            && base64::engine::general_purpose::STANDARD.decode(&self.archive).is_ok_and(|bytes| !bytes.is_empty() && bytes.len()<=1024*1024)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub authority: DefaultAuthority,
    native: NativeConfig,
    options: Options,
    url: String,
    pub source: SourceProof,
}

impl Snapshot {
    pub(crate) fn valid(&self) -> bool {
        self.authority.valid()
            && self.source.valid()
            && self.native.valid(&self.source)
            && self.options.valid()
            && self.url.starts_with("file://")
            && self.url.len() <= 16_384
    }

    pub(crate) fn target_matches(&self, original: &Self, target: &SourceProof) -> bool {
        self.valid()
            && self.authority == original.authority
            && &self.source == target
            && self.options == original.options
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Peek {
    pub authority: DefaultAuthority,
    pub path: String,
}

#[repr(C)]
struct Buffer {
    bytes: *mut u8,
    length: usize,
}

unsafe extern "C" {
    fn lw_default_free(bytes: *mut u8);
    fn lw_default_prove(
        path: *const std::ffi::c_char,
        personal: i32,
        stamp: *const u8,
        length: usize,
        out: *mut Buffer,
    ) -> i32;
    fn lw_default_peek(pid: i32, out: *mut Buffer) -> i32;
    fn lw_default_observe(
        pid: i32,
        path: *const std::ffi::c_char,
        personal: i32,
        stamp: *const u8,
        length: usize,
        out: *mut Buffer,
    ) -> i32;
    fn lw_default_set(pid: i32, request: *const u8, length: usize) -> i32;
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
        unsafe { lw_default_free(buffer.bytes) };
    }
    decoded
}

// A fresh exact unique WindowServer name lookup is required for every
// explicit action (and a bounded pending readback), never per frame. Only
// the targeted process metadata enters the native authority proof. No app
// or process inventory is retained/logged. Child timeout affects only our
// own short-lived query, not any system or user process.
pub(crate) fn allowed() -> bool {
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

pub(crate) fn prove(stamp: &Stamp, personal: bool) -> Option<SourceProof> {
    if !allowed() || !stamp.current() {
        return None;
    }
    let path = CString::new(stamp.path.as_str()).ok()?;
    let bytes = serde_json::to_vec(stamp).ok()?;
    // SAFETY: path and exact pre-open stamp bytes live throughout the call; output is owned by wire.
    wire::<SourceProof>(|out| unsafe {
        lw_default_prove(path.as_ptr(), i32::from(personal), bytes.as_ptr(), bytes.len(), out)
    })
    .filter(|proof| proof.valid() && &proof.stamp == stamp && stamp.current())
}

pub(crate) fn peek(_mtm: MainThreadMarker) -> Option<Peek> {
    let pid = server_pid()?;
    // SAFETY: typed main-thread token, bounded process query, valid output pointer.
    wire::<Peek>(|out| unsafe { lw_default_peek(pid, out) })
        .filter(|value| value.authority.valid() && Path::new(&value.path).is_absolute())
}

pub(crate) fn observe(_mtm: MainThreadMarker, stamp: &Stamp, personal: bool) -> Option<Snapshot> {
    let pid = server_pid()?;
    if !stamp.current() {
        return None;
    }
    let path = CString::new(stamp.path.as_str()).ok()?;
    let bytes = serde_json::to_vec(stamp).ok()?;
    // SAFETY: main-thread token, live NUL-terminated path and exact pre-open stamp; output is owned by wire.
    wire::<Snapshot>(|out| unsafe {
        lw_default_observe(pid, path.as_ptr(), i32::from(personal), bytes.as_ptr(), bytes.len(), out)
    })
    .filter(|snapshot| snapshot.valid() && &snapshot.source.stamp == stamp && stamp.current())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Invocation {
    NotCalled,
    Accepted,
    Uncertain,
}

#[derive(Serialize)]
struct SetRequest<'a> {
    current: &'a Snapshot,
    target: &'a SourceProof,
    options: &'a Options,
    restoring: bool,
}

/// The caller must durably record exact pending generation and target lease
/// before invoking. `Accepted` reports only the API return, not actual use.
pub(crate) fn invoke(
    _mtm: MainThreadMarker,
    current: &Snapshot,
    target: &SourceProof,
    original: &Snapshot,
    restoring: bool,
) -> Invocation {
    if !current.valid() || !original.valid() || !target.valid() || current.authority != original.authority {
        return Invocation::NotCalled;
    }
    let Some(pid) = server_pid() else { return Invocation::NotCalled };
    let request = SetRequest { current, target, options: &original.options, restoring };
    let Ok(bytes) = serde_json::to_vec(&request) else { return Invocation::NotCalled };
    if bytes.len() > MAX_WIRE {
        return Invocation::NotCalled;
    }
    // SAFETY: main-thread token and bounded, live byte range. The native adapter revalidates exact
    // current authority, source and options before its sole public setter; no pointer escapes.
    match unsafe { lw_default_set(pid, bytes.as_ptr(), bytes.len()) } {
        0 => Invocation::NotCalled,
        1 => Invocation::Accepted,
        _ => Invocation::Uncertain,
    }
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

#[cfg(test)]
#[path = "default_screen_stress.rs"]
mod default_screen_stress;
