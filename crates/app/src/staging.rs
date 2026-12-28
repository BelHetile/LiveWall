//! Strict identity for the separately compiled, isolated full-app staging run.
//! A verified profile is consumed by the dedicated startup path; production
//! never obtains a staging capability through environment or plist overrides.

use std::fmt::Write as _;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use objc2_core_foundation::{CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{NSBundle, NSNumber, NSString};
use objc2_security::{
    SecCSFlags, SecCode, SecStaticCode, kSecCSCheckNestedCode, kSecCSDynamicInformation, kSecCSSigningInformation,
    kSecCSStrictValidate, kSecCodeInfoStatus, kSecCodeInfoUnique,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ptr::NonNull;

pub const BINARY_MARKER: &str = "LIVEWALL_FULL_STAGING_PROTOCOL_2_ISOLATED";
const ROOT_PREFIX: &str = "livewall-updater-qa.";
const ID_PREFIX: &str = "io.github.belhetile.livewall.qa.updater.";
const BUNDLE: &str = "LiveWallStaging.app";
const EXECUTABLE: &str = "LiveWallStaging";
const MARKER: &str = ".livewall-staging.json";
const RESOURCE: &str = "Contents/Resources/QA-staging.json";
const LIMIT: u64 = 4096;
const MAX_EXECUTABLE: u64 = 128 * 1024 * 1024;
static ACTIVE: OnceLock<Arc<VerifiedProfile>> = OnceLock::new();

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Marker {
    protocol: u32,
    nonce: String,
    bundle_id: String,
    feed: String,
    public_key: String,
    data: String,
    socket: String,
    sources: String,
    root_dev: u64,
    root_ino: u64,
    data_dev: u64,
    data_ino: u64,
    sources_dev: u64,
    sources_ino: u64,
    from_build: u64,
    target_build: u64,
}

/// Exact actual signed staging identity, not a version-only install proof.
/// The offered target code digest is authenticated separately by the signed
/// fixture appcast; it is not embedded in its own signed resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageIdentity {
    pub nonce: String,
    pub bundle_id: String,
    pub feed: String,
    pub public_key: String,
    pub root_dev: u64,
    pub root_ino: u64,
    pub data_dev: u64,
    pub data_ino: u64,
    pub sources_dev: u64,
    pub sources_ino: u64,
    pub from_build: u64,
    pub target_build: u64,
    pub current_build: u64,
    pub executable_sha256: String,
    pub bundle_cdhash: String,
}

/// Opaque proof of this exact private root and signed running app only. Keep
/// the directory descriptors open so the named identities can be checked
/// against their original inodes throughout the session.
#[derive(Debug)]
pub struct VerifiedProfile {
    root: PathBuf,
    root_dir: File,
    data_dir: File,
    sources_dir: File,
    marker: Vec<u8>,
    identity: StageIdentity,
}

impl VerifiedProfile {
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
    #[must_use]
    pub fn app_path(&self) -> PathBuf {
        self.root.join(BUNDLE)
    }
    #[must_use]
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.root.join("ipc.sock")
    }
    #[must_use]
    pub fn sources(&self) -> PathBuf {
        self.root.join("sources")
    }
    #[must_use]
    pub fn identity(&self) -> &StageIdentity {
        &self.identity
    }

    /// Check the exact named root, data and sources against their held inodes
    /// and the sealed marker, without inspecting any other profile.
    ///
    /// # Errors
    /// Refuses a replaced path, marker, socket or invalid access policy.
    pub fn verify_paths(&self) -> io::Result<()> {
        for (path, held) in
            [(&self.root, &self.root_dir), (&self.data(), &self.data_dir), (&self.sources(), &self.sources_dir)]
        {
            let current = directory(path, true)?;
            if !same(&current.metadata()?, &held.metadata()?) {
                return Err(invalid("staging directory identity changed"));
            }
        }
        if read_marker(&self.root.join(MARKER), true)? != self.marker {
            return Err(invalid("staging root marker changed"));
        }
        check_socket(&self.socket())
    }

    /// Repeat the strict local code/resource seal, build and actual executable
    /// digest checks before a critical update boundary, never on a UI timer.
    ///
    /// # Errors
    /// Refuses any changed bundle, profile or signed identity.
    pub fn verify_current(&self) -> io::Result<()> {
        self.verify_paths()?;
        let current = validate_current_bundle()?;
        if current.root != self.root || current.identity != self.identity || current.marker != self.marker {
            return Err(invalid("staging signed executable identity changed"));
        }
        Ok(())
    }
}

/// The only activation path consumes a fresh proof from the exact dedicated
/// staging binary. The actual App/Engine/UI adapters are required by the
/// separate staging startup call; no production constructor is selected.
///
/// # Errors
/// Refuses invalid or repeated activation.
pub fn activate(profile: VerifiedProfile) -> io::Result<Arc<VerifiedProfile>> {
    profile.verify_current()?;
    let profile = Arc::new(profile);
    ACTIVE.set(Arc::clone(&profile)).map_err(|_| invalid("staging runtime already activated"))?;
    Ok(profile)
}

#[must_use]
pub fn active_profile() -> Option<&'static Arc<VerifiedProfile>> {
    ACTIVE.get()
}

#[must_use]
pub fn app_startup_authorized() -> bool {
    active_profile().is_some()
}

/// Record the successful target-clear callback only in the held fixture root.
/// The separate App startup calls this exclusively after its exact verified
/// `complete_staging_install()` result is true. It never overwrites evidence.
///
/// # Errors
/// Refuses any unresolved, absent, changed or previously recorded fixture.
pub fn record_completion_receipt() -> io::Result<()> {
    use std::io::Write as _;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let profile = active_profile().ok_or_else(|| invalid("staging capability inactive"))?;
    profile.verify_current()?;
    let identity = profile.identity();
    if identity.current_build != identity.target_build
        || !std::fs::symlink_metadata(profile.data().join("update-installation.json"))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        return Err(invalid("staging completion remains unresolved"));
    }
    let receipt = serde_json::to_vec(&serde_json::json!({
        "protocol":2,"verified_target_cleared":true,"build":identity.current_build,
        "bundle_cdhash":identity.bundle_cdhash,"executable_sha256":identity.executable_sha256,
        "pid":std::process::id()
    }))
    .map_err(io::Error::other)?;
    // SAFETY: held private root descriptor, fixed direct-child filename,
    // exclusive creation with no symlink following; no path outside fixture.
    let raw = unsafe {
        libc::openat(
            profile.root_dir.as_raw_fd(),
            c"staging-completion.json".as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    crate::storage::owner_only_acl(&file)?;
    file.write_all(&receipt)?;
    file.sync_all()?;
    profile.root_dir.sync_all()?;
    profile.verify_paths()
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn valid_nonce(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_feed(value: &str) -> bool {
    let Some(port) = value.strip_prefix("http://127.0.0.1:").and_then(|rest| rest.strip_suffix("/appcast.xml")) else {
        return false;
    };
    port.parse::<u16>().is_ok_and(|number| number != 0 && number.to_string() == port)
}

fn valid_key(value: &str) -> bool {
    STANDARD
        .decode(value)
        .is_ok_and(|bytes| bytes.len() == 32 && bytes.iter().any(|byte| *byte != 0) && STANDARD.encode(bytes) == value)
}

fn valid_marker(marker: &Marker) -> bool {
    marker.protocol == 2
        && valid_nonce(&marker.nonce)
        && marker.bundle_id == format!("{ID_PREFIX}{}", marker.nonce)
        && valid_feed(&marker.feed)
        && valid_key(&marker.public_key)
        && marker.data == "data"
        && marker.socket == "ipc.sock"
        && marker.sources == "sources"
        && marker.root_dev != 0
        && marker.root_ino != 0
        && marker.data_dev == marker.root_dev
        && marker.data_ino != 0
        && marker.data_ino != marker.root_ino
        && marker.sources_dev == marker.root_dev
        && marker.sources_ino != 0
        && marker.sources_ino != marker.root_ino
        && marker.sources_ino != marker.data_ino
        && marker.from_build != 0
        && marker.target_build > marker.from_build
}

fn blocked_env(name: &std::ffi::OsStr) -> bool {
    let name = name.as_encoded_bytes();
    name.starts_with(b"LIVEWALL_") || name.starts_with(b"LW_") || name.starts_with(b"DYLD_")
}

fn layout_matches(exe: &Path, app: &Path, root: &Path, nonce: &str) -> bool {
    valid_nonce(nonce)
        && root == Path::new("/private/tmp").join(format!("{ROOT_PREFIX}{nonce}"))
        && app == root.join(BUNDLE)
        && exe == app.join("Contents/MacOS").join(EXECUTABLE)
}

fn uid() -> u32 {
    // No arguments or mutation.
    unsafe { libc::geteuid() }
}

fn same(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn directory(path: &Path, private: bool) -> io::Result<File> {
    // Reject symlinked ancestors and the leaf. The open descriptor is also
    // checked against the named inode before reading anything underneath it.
    if path.canonicalize()? != path {
        return Err(invalid("staging directory is aliased"));
    }
    let meta = fs::symlink_metadata(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let opened = file.metadata()?;
    if !meta.is_dir()
        || !same(&meta, &opened)
        || opened.uid() != uid()
        || (private && opened.mode() & 0o7777 != 0o700)
        || (!private && opened.mode() & 0o022 != 0)
    {
        return Err(invalid("staging directory identity or permissions are invalid"));
    }
    crate::storage::owner_only_acl(&file)?;
    Ok(file)
}

fn read_marker(path: &Path, private: bool) -> io::Result<Vec<u8>> {
    // No FIFO/device open, alias or writable-by-other-users marker.
    if path.canonicalize()? != path {
        return Err(invalid("staging marker is aliased"));
    }
    let named = fs::symlink_metadata(path)?;
    if !named.is_file() || named.nlink() != 1 || named.uid() != uid() || named.len() > LIMIT {
        return Err(invalid("staging marker is not a regular owned file"));
    }
    let file =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)?;
    let meta = file.metadata()?;
    if !same(&meta, &named)
        || !meta.is_file()
        || meta.uid() != uid()
        || meta.nlink() != 1
        || meta.len() > LIMIT
        || (private && meta.mode() & 0o7777 != 0o600)
        || (!private && meta.mode() & 0o022 != 0)
    {
        return Err(invalid("invalid staging marker"));
    }
    crate::storage::owner_only_acl(&file)?;
    let mut bytes = Vec::new();
    (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT || !same(&meta, &fs::symlink_metadata(path)?) {
        return Err(invalid("staging marker changed"));
    }
    Ok(bytes)
}

fn check_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta)
            if meta.file_type().is_socket()
                && meta.uid() == uid()
                && meta.mode() & 0o7777 == 0o600
                && path.canonicalize()? == path =>
        {
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(invalid("staging socket path is unsafe")),
    }
}

fn info_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let value = bundle.objectForInfoDictionaryKey(&NSString::from_str(key))?;
    value.downcast_ref::<NSString>().map(ToString::to_string)
}

fn canonical_build(value: &str) -> Option<u64> {
    let number = value.parse::<u64>().ok()?;
    (number != 0 && value == number.to_string()).then_some(number)
}

fn file_hash(path: &Path) -> io::Result<String> {
    let named = fs::symlink_metadata(path)?;
    let mut file =
        OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)?;
    let before = file.metadata()?;
    if !named.is_file()
        || !same(&named, &before)
        || named.uid() != uid()
        || named.nlink() != 1
        || named.len() > MAX_EXECUTABLE
    {
        return Err(invalid("staging executable cannot be hashed safely"));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        total += u64::try_from(size).map_err(io::Error::other)?;
        if total > MAX_EXECUTABLE {
            return Err(invalid("staging executable is too large"));
        }
        hash.update(&buffer[..size]);
    }
    let after = file.metadata()?;
    if !same(&before, &after)
        || !same(&before, &fs::symlink_metadata(path)?)
        || before.len() != total
        || before.modified()? != after.modified()?
    {
        return Err(invalid("staging executable changed while hashing"));
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn sealed_cdhash(app: &Path) -> Option<String> {
    let url = crate::cf::cf_file_url(app)?;
    let mut raw = std::ptr::null();
    let status = unsafe { SecStaticCode::create_with_path(&url, SecCSFlags::DefaultFlags, NonNull::from(&mut raw)) };
    if status != 0 {
        return None;
    }
    let code = unsafe { CFRetained::from_raw(NonNull::new(raw.cast_mut())?) };
    // Verify strict local code/resource seal, not a certificate/network trust query.
    let flags = SecCSFlags(kSecCSCheckNestedCode | kSecCSStrictValidate) | SecCSFlags::NoNetworkAccess;
    if unsafe { code.check_validity(flags, None) } != 0 {
        return None;
    }
    let info = signing_information(&code, SecCSFlags(kSecCSSigningInformation))?;
    cdhash(&info)
}

fn signing_information(code: &SecStaticCode, flags: SecCSFlags) -> Option<CFRetained<CFDictionary>> {
    let mut info = std::ptr::null();
    if unsafe { SecCode::copy_signing_information(code, flags, NonNull::from(&mut info)) } != 0 {
        return None;
    }
    Some(unsafe { CFRetained::from_raw(NonNull::new(info.cast_mut())?) })
}

fn cdhash(info: &CFDictionary) -> Option<String> {
    let info: &CFDictionary<CFString, CFType> = unsafe { info.cast_unchecked() };
    let unique = info.get(unsafe { kSecCodeInfoUnique })?;
    let bytes = unique.downcast_ref::<CFData>()?.to_vec();
    if bytes.len() != 20 || bytes.iter().all(|byte| *byte == 0) {
        return None;
    }
    let mut out = String::with_capacity(40);
    for byte in bytes {
        write!(&mut out, "{byte:02x}").ok()?;
    }
    Some(out)
}

/// The public dynamic Security object represents this actual running process,
/// not a pathname that could be replaced during startup. The SDK explicitly
/// documents that `CopySigningInformation` accepts either kind of code object,
/// including dynamic information only for `SecCodeRef`. The dynamic validity
/// check is documented secure against changes to the originating filesystem.
fn running_cdhash() -> Option<String> {
    let mut raw = std::ptr::null_mut();
    if unsafe { SecCode::copy_self(SecCSFlags::DefaultFlags, NonNull::from(&mut raw)) } != 0 {
        return None;
    }
    let code = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
    let valid = || unsafe { code.check_validity(SecCSFlags::NoNetworkAccess, None) == 0 };
    if !valid() {
        return None;
    }
    // SAFETY: Security's public SecCodeCopySigningInformation accepts the
    // opaque SecCodeRef as well as SecStaticCodeRef, although the generated
    // Rust binding uses the static reference type. Keep the dynamic object
    // alive and request its dynamic status, never a new file-path code reference.
    let as_code = unsafe { &*std::ptr::from_ref(&*code).cast::<SecStaticCode>() };
    // NoNetworkAccess is a validation flag, not an information-query flag.
    // The pinned public API rejects it here with errSecCSInvalidFlags; both
    // surrounding dynamic validity checks retain the no-network flag.
    let info = signing_information(as_code, SecCSFlags(kSecCSSigningInformation | kSecCSDynamicInformation))?;
    let dictionary: &CFDictionary<CFString, CFType> = unsafe { info.cast_unchecked() };
    let status = dictionary.get(unsafe { kSecCodeInfoStatus })?;
    let _dynamic_status = status.downcast_ref::<CFNumber>()?;
    let hash = cdhash(&info)?;
    valid().then_some(hash)
}

fn same_running_image(static_hash: &str, dynamic_hash: Option<&str>) -> bool {
    static_hash.len() == 40
        && static_hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && static_hash.bytes().any(|byte| byte != b'0')
        && dynamic_hash == Some(static_hash)
}

/// A read-only identity preflight for the separate staging executable. It
/// never creates files/directories, binds a socket, accesses the production
/// profile, initializes an `AppKit` application or starts a service.
///
/// # Errors
/// Refuses any incomplete, aliased, differently owned, unsealed, externally
/// configured or non-loopback staging identity.
pub fn validate_current_bundle() -> io::Result<VerifiedProfile> {
    if !cfg!(target_arch = "aarch64")
        || std::env::vars_os().any(|(key, _)| blocked_env(&key))
        || std::env::args_os().count() != 1
    {
        return Err(invalid("staging launch overrides are forbidden"));
    }
    let exe = std::env::current_exe()?;
    let bundle = NSBundle::mainBundle();
    let app = PathBuf::from(bundle.bundlePath().to_string());
    let root = app.parent().ok_or_else(|| invalid("not a canonical staging bundle"))?;
    let nonce = root
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .and_then(|name| name.strip_prefix(ROOT_PREFIX))
        .ok_or_else(|| invalid("not a disposable staging root"))?;
    if !layout_matches(&exe, &app, root, nonce) || exe.canonicalize()? != exe || app.canonicalize()? != app {
        return Err(invalid("staging executable location is not authorized"));
    }
    let executable = fs::symlink_metadata(&exe)?;
    if !executable.is_file()
        || executable.nlink() != 1
        || executable.uid() != uid()
        || executable.mode() & 0o022 != 0
        || executable.mode() & 0o100 == 0
    {
        return Err(invalid("staging executable file is not owned and executable"));
    }
    let root_dir = directory(root, true)?;
    let data_dir = directory(&root.join("data"), true)?;
    let sources_dir = directory(&root.join("sources"), true)?;
    for path in [&app, &app.join("Contents"), &app.join("Contents/MacOS"), &app.join("Contents/Resources")] {
        let _dir = directory(path, false)?;
    }
    let outer = read_marker(&root.join(MARKER), true)?;
    let embedded = read_marker(&app.join(RESOURCE), false)?;
    let bundle_cdhash = sealed_cdhash(&app).ok_or_else(|| invalid("staging code seal cannot be verified"))?;
    if outer != embedded {
        return Err(invalid("staging marker is not sealed by this bundle"));
    }
    let marker: Marker = serde_json::from_slice(&embedded).map_err(|_| invalid("invalid staging marker schema"))?;
    let protocol = bundle
        .objectForInfoDictionaryKey(&NSString::from_str("LiveWallStagingProtocol"))
        .and_then(|value| value.downcast_ref::<NSNumber>().map(NSNumber::doubleValue));
    let current_build = info_string(&bundle, "CFBundleVersion")
        .and_then(|value| canonical_build(&value))
        .ok_or_else(|| invalid("invalid staging build number"))?;
    let root_meta = root_dir.metadata()?;
    let data_meta = data_dir.metadata()?;
    let sources_meta = sources_dir.metadata()?;
    if !valid_marker(&marker)
        || marker.nonce != nonce
        || (current_build != marker.from_build && current_build != marker.target_build)
        || (root_meta.dev(), root_meta.ino()) != (marker.root_dev, marker.root_ino)
        || (data_meta.dev(), data_meta.ino()) != (marker.data_dev, marker.data_ino)
        || (sources_meta.dev(), sources_meta.ino()) != (marker.sources_dev, marker.sources_ino)
        || protocol.is_none_or(|value| value.to_bits() != 2.0f64.to_bits())
        || bundle.bundleIdentifier().map(|value| value.to_string()).as_deref() != Some(marker.bundle_id.as_str())
        || info_string(&bundle, "CFBundleExecutable").as_deref() != Some(EXECUTABLE)
        || info_string(&bundle, "SUFeedURL").as_deref() != Some(marker.feed.as_str())
        || info_string(&bundle, "SUPublicEDKey").as_deref() != Some(marker.public_key.as_str())
    {
        return Err(invalid("staging bundle identity, protocol or fixture feed does not match"));
    }
    check_socket(&root.join("ipc.sock"))?;
    let build_marker = read_marker(&app.join("Contents/Resources/QA-build"), false)?;
    if build_marker != current_build.to_string().as_bytes() {
        return Err(invalid("staging build resource does not match signed Info"));
    }
    let executable_sha256 = file_hash(&exe)?;
    if !same_running_image(&bundle_cdhash, running_cdhash().as_deref()) {
        return Err(invalid("running staging code does not match the verified bundle"));
    }
    let identity = StageIdentity {
        nonce: marker.nonce,
        bundle_id: marker.bundle_id,
        feed: marker.feed,
        public_key: marker.public_key,
        root_dev: marker.root_dev,
        root_ino: marker.root_ino,
        data_dev: marker.data_dev,
        data_ino: marker.data_ino,
        sources_dev: marker.sources_dev,
        sources_ino: marker.sources_ino,
        from_build: marker.from_build,
        target_build: marker.target_build,
        current_build,
        executable_sha256,
        bundle_cdhash,
    };
    Ok(VerifiedProfile { root: root.to_path_buf(), root_dir, data_dir, sources_dir, marker: outer, identity })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Marker {
        let nonce = "0123456789abcdef0123456789abcdef".to_owned();
        Marker {
            protocol: 2,
            bundle_id: format!("{ID_PREFIX}{nonce}"),
            nonce,
            feed: "http://127.0.0.1:49152/appcast.xml".into(),
            public_key: STANDARD.encode([1u8; 32]),
            data: "data".into(),
            socket: "ipc.sock".into(),
            sources: "sources".into(),
            root_dev: 1,
            root_ino: 2,
            data_dev: 1,
            data_ino: 3,
            sources_dev: 1,
            sources_ino: 4,
            from_build: 9001,
            target_build: 9002,
        }
    }

    #[test]
    fn only_exact_fixture_identity_and_loopback_are_valid() {
        assert!(valid_marker(&fixture()));
        for feed in [
            "https://127.0.0.1:123/appcast.xml",
            "http://localhost:123/appcast.xml",
            "http://127.0.0.2:123/appcast.xml",
            "http://127.0.0.1:0/appcast.xml",
            "http://127.0.0.1:65536/appcast.xml",
            "http://127.0.0.1:001/appcast.xml",
            "http://127.0.0.1:123/appcast.xml?x",
            "http://127.0.0.1:123/../appcast.xml",
            "https://github.com/appcast.xml",
        ] {
            let mut marker = fixture();
            marker.feed = feed.into();
            assert!(!valid_marker(&marker));
        }
        let mut marker = fixture();
        marker.bundle_id = "io.github.belhetile.livewall".into();
        assert!(!valid_marker(&marker));
        let mut marker = fixture();
        marker.data = "../data".into();
        assert!(!valid_marker(&marker));
        let mut marker = fixture();
        marker.public_key = STANDARD.encode([0u8; 32]);
        assert!(!valid_marker(&marker));
        let mut marker = fixture();
        marker.socket = "/tmp/control.sock".into();
        assert!(!valid_marker(&marker));
    }

    #[test]
    fn exact_path_is_stable_across_relaunch_and_not_the_update_staging_copy() {
        let marker = fixture();
        let root = Path::new("/private/tmp").join(format!("{ROOT_PREFIX}{}", marker.nonce));
        let app = root.join(BUNDLE);
        let exe = app.join("Contents/MacOS").join(EXECUTABLE);
        assert!(layout_matches(&exe, &app, &root, &marker.nonce));
        let next = root.join("next").join(BUNDLE);
        assert!(!layout_matches(&next.join("Contents/MacOS").join(EXECUTABLE), &next, &root, &marker.nonce));
        assert!(!layout_matches(&exe, Path::new("/Applications/LiveWall.app"), &root, &marker.nonce));
        let other = PathBuf::from("/tmp").join(root.file_name().unwrap());
        assert!(!layout_matches(&exe, &app, &other, &marker.nonce));
        assert!(!app_startup_authorized());
        assert_eq!(canonical_build("9001"), Some(9001));
        assert!(canonical_build("09001").is_none());
        assert!(canonical_build("0").is_none());
    }

    #[test]
    fn private_marker_and_directory_reject_aliases_permissions_and_nonregular_leaves() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(directory(&root, true).is_ok());
        let marker = root.join("marker");
        fs::write(&marker, b"fixture").unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_marker(&marker, true).unwrap(), b"fixture");
        let link = root.join("alias");
        symlink(&marker, &link).unwrap();
        assert!(read_marker(&link, true).is_err());
        let hard = root.join("hard");
        fs::hard_link(&marker, &hard).unwrap();
        assert!(read_marker(&marker, true).is_err());
        fs::remove_file(hard).unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_marker(&marker, true).is_err());
        assert!(read_marker(&root, true).is_err());
        assert!(check_socket(&marker).is_err());
        assert!(check_socket(&root.join("absent.sock")).is_ok());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(directory(&root, true).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn running_identity_must_exactly_match_strict_static_cdhash() {
        let expected = "0123456789abcdef0123456789abcdef01234567";
        assert!(same_running_image(expected, Some(expected)));
        assert!(!same_running_image(expected, None));
        assert!(!same_running_image(expected, Some("1123456789abcdef0123456789abcdef01234567")));
        assert!(!same_running_image(expected, Some("0123456789ABCDEF0123456789ABCDEF01234567")));
        assert!(!same_running_image("abc", Some("abc")));
        let zero = "0".repeat(40);
        assert!(!same_running_image(&zero, Some(&zero)));
    }

    #[test]
    fn overrides_are_forbidden() {
        for key in
            ["LIVEWALL_DATA_DIR", "LIVEWALL_SOCKET", "LIVEWALL_TEST_UNLOCKED", "LW_UI_SIZE", "DYLD_INSERT_LIBRARIES"]
        {
            assert!(blocked_env(std::ffi::OsStr::new(key)));
        }
        assert!(!blocked_env(std::ffi::OsStr::new("HOME")));
    }
}

#[cfg(test)]
#[path = "staging_identity_stress.rs"]
mod staging_identity_stress;
