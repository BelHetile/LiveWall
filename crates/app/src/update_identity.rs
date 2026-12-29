//! Local signed running-image proof shared by production and isolated staging.
//! No code signing key, network, updater helper or install action is used here.
use std::fmt::Write as _;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::ptr::NonNull;

use base64::Engine as _;
use objc2_core_foundation::{CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::NSBundle;
use objc2_security::{
    SecCSFlags, SecCode, SecStaticCode, kSecCSCheckNestedCode, kSecCSDynamicInformation, kSecCSSigningInformation,
    kSecCSStrictValidate, kSecCodeInfoStatus, kSecCodeInfoUnique,
};
use sha2::{Digest, Sha256};

const MAX_EXECUTABLE: u64 = 128 * 1024 * 1024;
const PRODUCT_PARENT: &str = "/Applications";
const PRODUCT_APP: &str = crate::updater::APP_PATH;
const PRODUCT_EXE: &str = "/Applications/LiveWall.app/Contents/MacOS/LiveWall";

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn uid() -> u32 {
    // SAFETY: no parameters or side effects.
    unsafe { libc::geteuid() }
}

fn same(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

pub(crate) fn file_hash(path: &Path) -> io::Result<String> {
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
        return Err(invalid("update executable cannot be hashed safely"));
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
            return Err(invalid("update executable is too large"));
        }
        hash.update(&buffer[..size]);
    }
    let after = file.metadata()?;
    if !same(&before, &after)
        || !same(&before, &fs::symlink_metadata(path)?)
        || before.len() != total
        || before.modified()? != after.modified()?
    {
        return Err(invalid("update executable changed while hashing"));
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn sealed_cdhash(app: &Path) -> Option<String> {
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
pub(crate) fn running_cdhash() -> Option<String> {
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

pub(crate) fn same_running_image(static_hash: &str, dynamic_hash: Option<&str>) -> bool {
    static_hash.len() == 40
        && static_hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && static_hash.bytes().any(|byte| byte != b'0')
        && dynamic_hash == Some(static_hash)
}

/// Exact local production image. No staging, test or user-default feed
/// override can create this proof. The app inode may change across an install;
/// its canonical pathname and the enclosing directory identity cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProductionImage {
    pub build: u64,
    pub short_version: String,
    pub cdhash: [u8; 20],
    pub executable: [u8; 32],
    pub(crate) parent_dev: u64,
    pub(crate) parent_ino: u64,
    pub(crate) app_path_sha256: [u8; 32],
    pub(crate) bundle_id_sha256: [u8; 32],
    pub(crate) key_sha256: [u8; 32],
    pub(crate) feed_sha256: [u8; 32],
}

fn canonical_build(value: &str) -> Option<u64> {
    let number = value.parse::<u64>().ok()?;
    (number != 0 && value == number.to_string()).then_some(number)
}

pub(crate) fn production_overrides() -> bool {
    std::env::vars_os().any(|(name, _)| {
        let name = name.as_encoded_bytes();
        name.starts_with(b"LIVEWALL_") || name.starts_with(b"LW_") || name.starts_with(b"DYLD_")
    })
}

pub(crate) fn production_image() -> io::Result<ProductionImage> {
    use crate::updater::{APP_ID, FEED, number, string, valid_key, valid_policy};
    let unavailable = || invalid("The installed production update identity could not be verified.");
    if !cfg!(target_arch = "aarch64")
        || cfg!(any(test, feature = "test-support"))
        || crate::staging_active()
        || production_overrides()
        || uid() != unsafe { libc::getuid() }
    {
        return Err(unavailable());
    }
    let app = Path::new(PRODUCT_APP);
    let exe = Path::new(PRODUCT_EXE);
    let parent = Path::new(PRODUCT_PARENT);
    let bundle = NSBundle::mainBundle();
    if Path::new(&bundle.bundlePath().to_string()) != app
        || bundle.executablePath().as_deref().map(ToString::to_string).as_deref() != Some(PRODUCT_EXE)
        || std::env::current_exe()? != exe
        || app.canonicalize()? != app
        || exe.canonicalize()? != exe
        || parent.canonicalize()? != parent
        || bundle.bundleIdentifier().as_deref().map(ToString::to_string).as_deref() != Some(APP_ID)
        || string(&bundle, "CFBundleExecutable").as_deref() != Some("LiveWall")
        || string(&bundle, "SUFeedURL").as_deref() != Some(FEED)
        || !valid_policy(|key| number(&bundle, key))
    {
        return Err(unavailable());
    }
    let build =
        canonical_build(&string(&bundle, "CFBundleVersion").ok_or_else(unavailable)?).ok_or_else(unavailable)?;
    let short_version = string(&bundle, "CFBundleShortVersionString").ok_or_else(unavailable)?;
    if semver::Version::parse(&short_version).is_err() {
        return Err(unavailable());
    }
    let key = string(&bundle, "SUPublicEDKey").filter(|key| valid_key(key)).ok_or_else(unavailable)?;
    let key = base64::engine::general_purpose::STANDARD.decode(key).map_err(io::Error::other)?;
    let parent_fd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(parent)?;
    let parent_meta = parent_fd.metadata()?;
    let app_meta = fs::symlink_metadata(app)?;
    if !parent_meta.is_dir() || parent_meta.mode() & 0o002 != 0 || !same(&parent_meta, &fs::symlink_metadata(parent)?)
        || !app_meta.is_dir() || app_meta.uid() != uid() || app_meta.mode() & 0o022 != 0
        // The narrow first supported path must be writable without an elevation handoff.
        || unsafe { libc::access(c"/Applications".as_ptr(), libc::W_OK) } != 0
        || unsafe { libc::access(c"/Applications/LiveWall.app".as_ptr(), libc::W_OK) } != 0
    {
        return Err(unavailable());
    }
    let static_hash = sealed_cdhash(app).ok_or_else(unavailable)?;
    let executable = file_hash(exe)?;
    if !same_running_image(&static_hash, running_cdhash().as_deref())
        || app.canonicalize()? != app
        || exe.canonicalize()? != exe
        || !same(&app_meta, &fs::symlink_metadata(app)?)
        || !same(&parent_meta, &fs::symlink_metadata(parent)?)
    {
        return Err(unavailable());
    }
    Ok(ProductionImage {
        build,
        short_version,
        cdhash: crate::control::decode_hex(&static_hash).ok_or_else(unavailable)?,
        executable: crate::control::decode_hex(&executable).ok_or_else(unavailable)?,
        parent_dev: parent_meta.dev(),
        parent_ino: parent_meta.ino(),
        app_path_sha256: Sha256::digest(PRODUCT_APP.as_bytes()).into(),
        bundle_id_sha256: Sha256::digest(APP_ID.as_bytes()).into(),
        key_sha256: Sha256::digest(key).into(),
        feed_sha256: Sha256::digest(FEED.as_bytes()).into(),
    })
}
