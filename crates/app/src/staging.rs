//! Full-product staging foundation. This preflight has no startup authority.
//! It validates a sealed, owner-only disposable identity but intentionally
//! cannot construct an App or enable an updater until all adapters exist.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use objc2_core_foundation::CFRetained;
use objc2_foundation::{NSBundle, NSNumber, NSString};
use objc2_security::{SecCSFlags, SecStaticCode, kSecCSCheckNestedCode, kSecCSStrictValidate};
use serde::Deserialize;
use std::ptr::NonNull;

pub const BINARY_MARKER: &str = "LIVEWALL_FULL_STAGING_PROTOCOL_1_PREFLIGHT_ONLY";
const ROOT_PREFIX: &str = "livewall-updater-qa.";
const ID_PREFIX: &str = "io.github.belhetile.livewall.qa.updater.";
const BUNDLE: &str = "LiveWallStaging.app";
const EXECUTABLE: &str = "LiveWallStaging";
const MARKER: &str = ".livewall-staging.json";
const RESOURCE: &str = "Contents/Resources/QA-staging.json";
const LIMIT: u64 = 4096;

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
}

/// Validated paths belonging only to this one disposable fixture. Possession
/// of this value is NOT permission to start any product or OS adapter.
#[derive(Debug)]
pub struct VerifiedProfile {
    root: PathBuf,
}

impl VerifiedProfile {
    #[must_use]
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.root.join("ipc.sock")
    }
}

/// This is deliberately separate from successful identity validation. No
/// activation setter exists in this foundation; the future integration must
/// explicitly supply verified no-effect OS, network and storage adapters.
#[must_use]
pub const fn app_startup_authorized() -> bool {
    false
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
    marker.protocol == 1
        && valid_nonce(&marker.nonce)
        && marker.bundle_id == format!("{ID_PREFIX}{}", marker.nonce)
        && valid_feed(&marker.feed)
        && valid_key(&marker.public_key)
        && marker.data == "data"
        && marker.socket == "ipc.sock"
        && marker.sources == "sources"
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

fn sealed_signature(app: &Path) -> bool {
    let Some(url) = crate::cf::cf_file_url(app) else { return false };
    let mut raw = std::ptr::null();
    let status = unsafe { SecStaticCode::create_with_path(&url, SecCSFlags::DefaultFlags, NonNull::from(&mut raw)) };
    if status != 0 {
        return false;
    }
    let Some(raw) = NonNull::new(raw.cast_mut()) else { return false };
    let code = unsafe { CFRetained::from_raw(raw) };
    // Local strict code/resource seal, not a certificate or network trust query.
    let flags = SecCSFlags(kSecCSCheckNestedCode | kSecCSStrictValidate) | SecCSFlags::NoNetworkAccess;
    unsafe { code.check_validity(flags, None) == 0 }
}

/// A read-only identity preflight for the separate staging executable. It
/// never creates files/directories, binds a socket, accesses the production
/// profile, initializes an `AppKit` application or starts a service.
///
/// # Errors
/// Refuses any incomplete, aliased, differently owned, unsealed, externally
/// configured or non-loopback staging identity.
pub fn validate_current_bundle() -> io::Result<VerifiedProfile> {
    if std::env::vars_os().any(|(key, _)| blocked_env(&key)) || std::env::args_os().count() != 1 {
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
    let _root = directory(root, true)?;
    let _data = directory(&root.join("data"), true)?;
    let _sources = directory(&root.join("sources"), true)?;
    for path in [&app, &app.join("Contents"), &app.join("Contents/MacOS"), &app.join("Contents/Resources")] {
        let _dir = directory(path, false)?;
    }
    let outer = read_marker(&root.join(MARKER), true)?;
    let embedded = read_marker(&app.join(RESOURCE), false)?;
    if outer != embedded || !sealed_signature(&app) {
        return Err(invalid("staging marker is not sealed by this bundle"));
    }
    let marker: Marker = serde_json::from_slice(&embedded).map_err(|_| invalid("invalid staging marker schema"))?;
    let protocol = bundle
        .objectForInfoDictionaryKey(&NSString::from_str("LiveWallStagingProtocol"))
        .and_then(|value| value.downcast_ref::<NSNumber>().map(NSNumber::doubleValue));
    if !valid_marker(&marker)
        || marker.nonce != nonce
        || protocol.is_none_or(|value| value.to_bits() != 1.0f64.to_bits())
        || bundle.bundleIdentifier().map(|value| value.to_string()).as_deref() != Some(marker.bundle_id.as_str())
        || info_string(&bundle, "CFBundleExecutable").as_deref() != Some(EXECUTABLE)
        || info_string(&bundle, "SUFeedURL").as_deref() != Some(marker.feed.as_str())
        || info_string(&bundle, "SUPublicEDKey").as_deref() != Some(marker.public_key.as_str())
    {
        return Err(invalid("staging bundle identity, protocol or fixture feed does not match"));
    }
    check_socket(&root.join("ipc.sock"))?;
    // This same owner-only path is used after a future Sparkle relaunch; no
    // HOME/TMPDIR/environment override selects it. No startup authority yet.
    Ok(VerifiedProfile { root: root.to_path_buf() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Marker {
        let nonce = "0123456789abcdef0123456789abcdef".to_owned();
        Marker {
            protocol: 1,
            bundle_id: format!("{ID_PREFIX}{nonce}"),
            nonce,
            feed: "http://127.0.0.1:49152/appcast.xml".into(),
            public_key: STANDARD.encode([1u8; 32]),
            data: "data".into(),
            socket: "ipc.sock".into(),
            sources: "sources".into(),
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
        let profile = VerifiedProfile { root: root.clone() };
        assert_eq!(profile.data(), root.join("data"));
        assert_eq!(profile.socket(), root.join("ipc.sock"));
        assert!(!app_startup_authorized());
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
    fn overrides_are_forbidden() {
        for key in
            ["LIVEWALL_DATA_DIR", "LIVEWALL_SOCKET", "LIVEWALL_TEST_UNLOCKED", "LW_UI_SIZE", "DYLD_INSERT_LIBRARIES"]
        {
            assert!(blocked_env(std::ffi::OsStr::new(key)));
        }
        assert!(!blocked_env(std::ffi::OsStr::new("HOME")));
    }
}
