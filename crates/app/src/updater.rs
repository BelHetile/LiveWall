//! Optional, main-thread-only Sparkle bridge. The app has no update transport,
//! signature parser, installer or relaunch mechanism of its own.

use std::cell::{Cell, OnceCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, extern_protocol, msg_send, sel};
use objc2_core_foundation::CFRetained;
use objc2_foundation::{NSArray, NSBundle, NSError, NSNumber, NSString, NSURL};
use objc2_security::{SecCSFlags, SecStaticCode, kSecCSCheckNestedCode, kSecCSStrictValidate};

mod activation;
mod driver;

pub(crate) use activation::production_install_enabled;
const SPARKLE_VERSION: &str = "2.11.2";
const SPARKLE_ID: &str = "org.sparkle-project.Sparkle";
pub(crate) const APP_ID: &str = "io.github.belhetile.livewall";
pub(crate) const APP_PATH: &str = "/Applications/LiveWall.app";
pub(crate) const FEED: &str = "https://github.com/BelHetile/LiveWall/releases/latest/download/appcast.xml";
const UNAVAILABLE: &str = "Updates are not configured for this build.";
const BUSY: &str = "The updater is busy.";
pub(crate) const POLICIES: &[(&str, bool)] = &[
    ("SUVerifyUpdateBeforeExtraction", true),
    ("SURequireSignedFeed", true),
    ("SURequireFeedBundleIdentifier", true),
    ("SUAllowsKeyRotationBeforeExtraction", false),
    ("SUAllowsPackageUpdates", false),
    ("SUEnableJavaScript", false),
    ("SUEnableAutomaticChecks", false),
    ("SUAllowsAutomaticUpdates", false),
    ("SUAutomaticallyUpdate", false),
    ("SUEnableSystemProfiling", false),
];

#[cfg(feature = "test-support")]
const QA_ID: &str = "io.github.belhetile.livewall.qa.updater.";
#[cfg(feature = "test-support")]
const QA_TEMP_PREFIX: &str = "livewall-updater-qa.";

#[derive(Clone, Copy)]
enum Mode {
    Production,
    #[cfg(feature = "test-support")]
    DisposableTest,
    #[cfg(feature = "staging-support")]
    ProductStaging,
}

// The settings are intentionally not mirrored in LiveWall's settings file. Sparkle
// persists the user's scheduling preference and manages the update session itself.
struct Runtime<T> {
    attempted: Cell<bool>,
    terminating: Cell<bool>,
    controller: OnceCell<T>,
}

impl<T> Runtime<T> {
    const fn new() -> Self {
        Self { attempted: Cell::new(false), terminating: Cell::new(false), controller: OnceCell::new() }
    }

    fn initialize(&self, create: impl FnOnce() -> Result<T, &'static str>) -> Result<(), &'static str> {
        if self.terminating.get() {
            return Err(UNAVAILABLE);
        }
        if self.attempted.replace(true) {
            return self.controller.get().map_or(Err(UNAVAILABLE), |_| Ok(()));
        }
        let controller = create()?;
        // Never retry on every menu validation or preference refresh.
        let _ = self.controller.set(controller);
        Ok(())
    }

    fn current(&self) -> Option<&T> {
        if self.terminating.get() { None } else { self.controller.get() }
    }

    fn stop(&self) {
        // Keep the controller alive until exit so Sparkle can finish its normal
        // install/quit/relaunch handshake. Merely disallow new commands.
        self.terminating.set(true);
    }
}

thread_local! {
    static UPDATER: Runtime<Controller> = const { Runtime::new() };
}

extern_protocol!(
    /// Delegate for the pinned Sparkle 2.11.2 updater.
    ///
    /// # Safety
    /// These selectors and return ownership match the optional methods of the
    /// upstream Objective-C protocol. Register only after the framework loads.
    #[allow(
        clippy::missing_safety_doc,
        reason = "objc2 extern_protocol expansion hides the Safety section above from Clippy"
    )]
    unsafe trait SPUUpdaterDelegate: NSObjectProtocol {
        #[unsafe(method(feedURLStringForUpdater:))]
        #[unsafe(method_family = none)]
        #[optional]
        fn feed_url(&self, updater: &AnyObject) -> Option<Retained<NSString>>;

        #[unsafe(method(allowedSystemProfileKeysForUpdater:))]
        #[unsafe(method_family = none)]
        #[optional]
        fn profile_keys(&self, updater: &AnyObject) -> Option<Retained<NSArray<NSString>>>;

        #[unsafe(method(updater:mayPerformUpdateCheck:error:))]
        #[optional]
        fn may_check(&self, updater: &AnyObject, check: isize, error: *mut *mut NSError) -> bool;

        #[unsafe(method(updater:shouldProceedWithUpdate:updateCheck:error:))]
        #[optional]
        fn may_offer(&self, updater: &AnyObject, item: &AnyObject, check: isize, error: *mut *mut NSError) -> bool;

        #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
        #[optional]
        fn finished(&self, updater: &AnyObject, check: isize, error: Option<&NSError>);
    }
);

struct DelegateIvars {
    feed: Retained<NSString>,
    gate: Rc<driver::Gate>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct FeedDelegate;

    unsafe impl NSObjectProtocol for FeedDelegate {}

    unsafe impl SPUUpdaterDelegate for FeedDelegate {
        #[unsafe(method_id(feedURLStringForUpdater:))]
        fn feed_url(&self, _updater: &AnyObject) -> Option<Retained<NSString>> {
            // The packaged feed, never a legacy SUFeedURL user-default override.
            Some(self.ivars().feed.clone())
        }

        #[unsafe(method_id(allowedSystemProfileKeysForUpdater:))]
        fn profile_keys(&self, _updater: &AnyObject) -> Option<Retained<NSArray<NSString>>> {
            Some(NSArray::new())
        }

        #[unsafe(method(updater:mayPerformUpdateCheck:error:))]
        fn may_check(&self, _updater: &AnyObject, _check: isize, _error: *mut *mut NSError) -> bool {
            self.ivars().gate.begin();
            true
        }

        #[unsafe(method(updater:shouldProceedWithUpdate:updateCheck:error:))]
        fn may_offer(&self, _updater: &AnyObject, item: &AnyObject, _check: isize, error: *mut *mut NSError) -> bool {
            if let Err(reason) = self.ivars().gate.validate_offer(item) {
                driver::set_error(error, reason);
                return false.into();
            }
            true
        }

        #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
        fn finished(&self, _updater: &AnyObject, _check: isize, _error: Option<&NSError>) {
            self.ivars().gate.finish();
        }
    }
);

impl FeedDelegate {
    fn new(mtm: MainThreadMarker, feed: &str, gate: Rc<driver::Gate>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars { feed: NSString::from_str(feed), gate });
        unsafe { msg_send![super(this), init] }
    }
}

pub(crate) fn string(bundle: &NSBundle, key: &str) -> Option<String> {
    let value = bundle.objectForInfoDictionaryKey(&NSString::from_str(key))?;
    value.downcast_ref::<NSString>().map(ToString::to_string)
}

pub(crate) fn number(bundle: &NSBundle, key: &str) -> Option<f64> {
    let value = bundle.objectForInfoDictionaryKey(&NSString::from_str(key))?;
    value.downcast_ref::<NSNumber>().map(NSNumber::doubleValue)
}

pub(crate) fn valid_key(key: &str) -> bool {
    STANDARD
        .decode(key)
        .is_ok_and(|bytes| bytes.len() == 32 && bytes.iter().any(|byte| *byte != 0) && STANDARD.encode(bytes) == key)
}

pub(crate) fn valid_policy(lookup: impl Fn(&str) -> Option<f64>) -> bool {
    POLICIES.iter().all(|(key, enabled)| {
        lookup(key).is_some_and(|number| number.to_bits() == f64::from(u8::from(*enabled)).to_bits())
    }) && lookup("SUSignedFeedFailureExpirationInterval").is_some_and(|number| number.to_bits() == 0.0f64.to_bits())
}

fn production_allowed(bundle_id: &str, profile_override: bool) -> bool {
    production_install_enabled()
        && bundle_id == APP_ID
        && !profile_override
        && !cfg!(any(test, feature = "test-support"))
}

#[cfg(feature = "test-support")]
fn qa_feed(feed: &str) -> bool {
    let Some(rest) = feed.strip_prefix("http://127.0.0.1:").or_else(|| feed.strip_prefix("https://127.0.0.1:")) else {
        return false;
    };
    let Some((port, path)) = rest.split_once('/') else { return false };
    port.parse::<u16>().is_ok_and(|port| port != 0)
        && !path.is_empty()
        && path.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte))
}

#[cfg(feature = "test-support")]
fn qa_location(app: &Path, id: &str, temp: &Path) -> bool {
    let Some(nonce) = id.strip_prefix(QA_ID) else { return false };
    let valid_nonce =
        !nonce.is_empty() && nonce.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-.".contains(&byte));
    let inside = app.strip_prefix(temp).ok().and_then(|path| path.components().next());
    valid_nonce
        && inside.and_then(|part| part.as_os_str().to_str()).is_some_and(|name| name.starts_with(QA_TEMP_PREFIX))
}

fn allowed(mode: Mode, app: &Path, id: &str, feed: &str) -> bool {
    match mode {
        Mode::Production => {
            let profile =
                std::env::var_os("LIVEWALL_DATA_DIR").is_some() || std::env::var_os("LIVEWALL_SOCKET").is_some();
            production_allowed(id, profile) && crate::update_identity::product_location(app) && feed == FEED
        }
        #[cfg(feature = "test-support")]
        Mode::DisposableTest => {
            let in_temp = [std::env::temp_dir(), PathBuf::from("/tmp")]
                .iter()
                .filter_map(|path| path.canonicalize().ok())
                .any(|temp| qa_location(app, id, &temp));
            !crate::staging_active() && in_temp && qa_feed(feed)
        }
        #[cfg(feature = "staging-support")]
        Mode::ProductStaging => crate::staging::active_profile().is_some_and(|profile| {
            let identity = profile.identity();
            profile.app_path() == app
                && identity.bundle_id == id
                && identity.feed == feed
                && qa_feed(feed)
                && profile.verify_current().is_ok()
        }),
    }
}

// Framework symlinks are expected within Versions/, but never follow a framework
// root or its executable out of this exact installed application bundle.
fn framework_location(app: &Path) -> Option<(PathBuf, PathBuf)> {
    let expected = app.join("Contents/Frameworks/Sparkle.framework");
    let root = expected.canonicalize().ok()?;
    if root != expected || !root.is_dir() {
        return None;
    }
    let executable = root.join("Versions/Current/Sparkle").canonicalize().ok()?;
    if !executable.starts_with(&root) || !executable.is_file() {
        return None;
    }
    Some((root, executable))
}

fn has_local_signature(app: &Path) -> bool {
    // This verifies the actual local code/resource seal, not a Developer ID or
    // remote certificate trust. Ad-hoc-signed releases are supported; Sparkle's
    // EdDSA verification authenticates remote content. Do not query the network.
    let Some(url) = crate::cf::cf_file_url(app) else { return false };
    let mut raw = std::ptr::null();
    let status = unsafe { SecStaticCode::create_with_path(&url, SecCSFlags::DefaultFlags, NonNull::from(&mut raw)) };
    if status != 0 {
        return false;
    }
    let Some(raw) = NonNull::new(raw.cast_mut()) else { return false };
    let code = unsafe { CFRetained::from_raw(raw) };
    let flags = SecCSFlags(kSecCSCheckNestedCode | kSecCSStrictValidate) | SecCSFlags::NoNetworkAccess;
    unsafe { code.check_validity(flags, None) == 0 }
}

fn framework_class(root: &Path, name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    let class = AnyClass::get(name)?;
    let bundle = unsafe { NSBundle::bundleForClass(class) };
    let actual = PathBuf::from(bundle.bundlePath().to_string()).canonicalize().ok()?;
    actual.starts_with(root).then_some(class)
}

struct Controller {
    // Retain every part of Sparkle's weak-delegate/controller graph until exit.
    _framework: Retained<NSBundle>,
    _delegate: Retained<FeedDelegate>,
    _driver: Retained<driver::UserDriver>,
    gate: Rc<driver::Gate>,
    updater: Retained<AnyObject>,
}

impl Controller {
    fn open(mtm: MainThreadMarker, mode: Mode) -> Result<Self, &'static str> {
        let bundle = NSBundle::mainBundle();
        let app = PathBuf::from(bundle.bundlePath().to_string()).canonicalize().map_err(|_| UNAVAILABLE)?;
        if app.extension().is_none_or(|ext| ext != "app") || !app.is_dir() {
            return Err(UNAVAILABLE);
        }
        let id = bundle.bundleIdentifier().ok_or(UNAVAILABLE)?.to_string();
        let feed = string(&bundle, "SUFeedURL").ok_or(UNAVAILABLE)?;
        let key = string(&bundle, "SUPublicEDKey").ok_or(UNAVAILABLE)?;
        if !allowed(mode, &app, &id, &feed) || !valid_key(&key) || !valid_policy(|key| number(&bundle, key)) {
            return Err(UNAVAILABLE);
        }
        // Source proof includes the actual running image and held canonical
        // account control root. Never load the production updater or contact
        // the feed when either identity cannot be verified.
        if matches!(mode, Mode::Production) && crate::app::production_update_source().is_none() {
            return Err(UNAVAILABLE);
        }
        #[cfg(feature = "staging-support")]
        if matches!(mode, Mode::ProductStaging)
            && crate::staging::active_profile().is_none_or(|profile| profile.identity().public_key != key)
        {
            return Err(UNAVAILABLE);
        }
        let (root, executable) = framework_location(&app).ok_or("The embedded Sparkle framework is missing.")?;
        // The build's pin and bundle ID are checked again before loading code.
        // Validate the signed bundle before any external update code is executed.
        if !has_local_signature(&app) {
            return Err("The application signature is invalid.");
        }
        let framework = NSBundle::bundleWithPath(&NSString::from_str(&root.to_string_lossy()))
            .ok_or("The embedded Sparkle framework is invalid.")?;
        let binary = framework.executablePath().and_then(|path| PathBuf::from(path.to_string()).canonicalize().ok());
        if string(&framework, "CFBundleShortVersionString").as_deref() != Some(SPARKLE_VERSION)
            || framework.bundleIdentifier().as_deref().map(ToString::to_string).as_deref() != Some(SPARKLE_ID)
            || binary.as_ref() != Some(&executable)
        {
            return Err("The embedded Sparkle framework does not match the pinned version.");
        }
        // SAFETY: this is the pinned, locally validated framework inside the main bundle.
        if let Err(error) = unsafe { framework.loadAndReturnError() } {
            tracing::warn!(error = %error.localizedDescription(), "Sparkle could not be loaded");
            return Err("The embedded Sparkle framework could not be loaded.");
        }
        Self::start(mtm, framework, &root, &feed, mode)
    }

    fn start(
        mtm: MainThreadMarker,
        framework: Retained<NSBundle>,
        root: &Path,
        feed: &str,
        mode: Mode,
    ) -> Result<Self, &'static str> {
        let class = framework_class(root, c"SPUUpdater").ok_or(UNAVAILABLE)?;
        let standard = framework_class(root, c"SPUStandardUserDriver").ok_or(UNAVAILABLE)?;
        if !class.responds_to(sel!(initWithHostBundle:applicationBundle:userDriver:delegate:))
            || !class.responds_to(sel!(checkForUpdates))
        {
            return Err(UNAVAILABLE);
        }
        let gate = driver::Gate::new(mode);
        let delegate = FeedDelegate::new(mtm, feed, gate.clone());
        let user_driver = driver::UserDriver::new(mtm, standard, gate.clone())?;
        let bundle = NSBundle::mainBundle();
        let allocated: Allocated<AnyObject> = unsafe { msg_send![class, alloc] };
        // SAFETY: pinned public API, both main-thread delegate and driver retained.
        let updater: Option<Retained<AnyObject>> = unsafe {
            msg_send![allocated, initWithHostBundle: &*bundle, applicationBundle: &*bundle,
                userDriver: ProtocolObject::<dyn driver::SPUUserDriver>::from_ref(&*user_driver),
                delegate: ProtocolObject::<dyn SPUUpdaterDelegate>::from_ref(&*delegate)]
        };
        let updater = updater.ok_or(UNAVAILABLE)?;
        if [
            sel!(startUpdater:),
            sel!(feedURL),
            sel!(canCheckForUpdates),
            sel!(sessionInProgress),
            sel!(automaticallyChecksForUpdates),
            sel!(setAutomaticallyChecksForUpdates:),
            sel!(allowsAutomaticUpdates),
            sel!(sendsSystemProfile),
            sel!(setSendsSystemProfile:),
        ]
        .iter()
        .any(|selector| !updater.class().responds_to(*selector))
        {
            return Err(UNAVAILABLE);
        }

        // Check the effective feed, not merely the Info.plist key, to ensure the
        // delegate took precedence over any old SUFeedURL preference.
        let effective: Option<Retained<NSURL>> = unsafe { msg_send![&*updater, feedURL] };
        if effective.and_then(|url| url.absoluteString()).as_deref().map(ToString::to_string).as_deref() != Some(feed) {
            return Err("Sparkle did not accept the configured feed.");
        }
        let automatic_install: bool = unsafe { msg_send![&*updater, allowsAutomaticUpdates] };
        if automatic_install {
            return Err("Sparkle automatic installation must be disabled.");
        }
        let sends_profile: bool = unsafe { msg_send![&*updater, sendsSystemProfile] };
        if sends_profile {
            let () = unsafe { msg_send![&*updater, setSendsSystemProfile: false] };
        }
        if gate.product_staging() {
            let () = unsafe { msg_send![&*updater, setAutomaticallyChecksForUpdates: false] };
        }
        let mut error: *mut NSError = std::ptr::null_mut();
        let started: bool = unsafe { msg_send![&*updater, startUpdater: &raw mut error] };
        if !started {
            if let Some(error) = unsafe { error.as_ref() } {
                tracing::warn!(error = %error.localizedDescription(), "Sparkle refused to start");
            }
            return Err("Sparkle could not start.");
        }
        Ok(Self { _framework: framework, _delegate: delegate, _driver: user_driver, gate, updater })
    }

    fn can_check(&self) -> bool {
        unsafe { msg_send![&*self.updater, canCheckForUpdates] }
    }

    fn automatically_checks(&self) -> bool {
        unsafe { msg_send![&*self.updater, automaticallyChecksForUpdates] }
    }

    fn set_automatically_checks(&self, on: bool) {
        if self.automatically_checks() != on {
            let () = unsafe { msg_send![&*self.updater, setAutomaticallyChecksForUpdates: on] };
        }
    }

    fn check(&self) -> Result<(), &'static str> {
        if !self.can_check() {
            return Err(BUSY);
        }
        // Sparkle brings an offer that is already there to the front.
        let () = unsafe { msg_send![&*self.updater, checkForUpdates] };
        Ok(())
    }
}

/// Initialize once, after `AppKit` has finished launching. Unconfigured builds
/// remain usable and never contact an update server.
pub fn start(mtm: MainThreadMarker) {
    if let Err(reason) = UPDATER.with(|runtime| runtime.initialize(|| Controller::open(mtm, Mode::Production))) {
        tracing::info!(%reason, "application updates are unavailable");
    }
}

/// For a separately signed, disposable native host only. Production builds do
/// not contain this entry point or its loopback feed/path exceptions.
#[cfg(feature = "test-support")]
pub fn start_test(mtm: MainThreadMarker) -> Result<(), &'static str> {
    UPDATER.with(|runtime| runtime.initialize(|| Controller::open(mtm, Mode::DisposableTest)))
}

/// Activate only the separately validated full-product staging runtime.
#[cfg(feature = "staging-support")]
pub fn start_staging(mtm: MainThreadMarker) -> Result<(), &'static str> {
    if !crate::staging_active() || !crate::app::with(|app| app.is_staging()).unwrap_or(false) {
        return Err(UNAVAILABLE);
    }
    UPDATER.with(|runtime| runtime.initialize(|| Controller::open(mtm, Mode::ProductStaging)))
}

/// Test-only simulated readiness for the validated disposable minimal host.
/// Never authorizes a production bundle or the full product's App state.
#[cfg(feature = "test-support")]
pub fn set_test_install_ready(_mtm: MainThreadMarker, ready: bool) -> bool {
    UPDATER.with(|runtime| runtime.current().is_some_and(|controller| controller.gate.set_test_ready(ready)))
}

/// Prevent new requests during `AppKit` termination without interrupting an
/// update which Sparkle is finishing after the process has quit.
pub fn stopping(_mtm: MainThreadMarker) {
    UPDATER.with(Runtime::stop);
}

/// The updater starts only when the last update is over.
pub fn waiting(_mtm: MainThreadMarker) -> bool {
    UPDATER.with(|runtime| !runtime.attempted.get())
}

/// An update was found by itself and waits for the user to look at it.
pub fn offer_unseen(_mtm: MainThreadMarker) -> bool {
    driver::unseen()
}

pub fn available(_mtm: MainThreadMarker) -> bool {
    UPDATER.with(|runtime| runtime.current().is_some())
}

pub fn can_check(_mtm: MainThreadMarker) -> bool {
    UPDATER.with(|runtime| runtime.current().is_some_and(Controller::can_check))
}

/// Why this copy gets no updates, and what the user can do about it.
pub(crate) fn unavailable() -> &'static str {
    let bundle = NSBundle::mainBundle();
    let id = bundle.bundleIdentifier().map(|id| id.to_string()).unwrap_or_default();
    let released = production_allowed(&id, crate::update_identity::production_overrides())
        && string(&bundle, "SUFeedURL").as_deref() == Some(FEED)
        && string(&bundle, "SUPublicEDKey").is_some_and(|key| valid_key(&key));
    let app = PathBuf::from(bundle.bundlePath().to_string());
    return released.then(|| crate::update_identity::wrong_place(&app)).flatten().unwrap_or(UNAVAILABLE);
}

pub fn check(_mtm: MainThreadMarker) -> Result<(), &'static str> {
    UPDATER.with(|runtime| runtime.current().ok_or_else(unavailable)?.check())
}

pub fn automatically_checks(_mtm: MainThreadMarker) -> bool {
    UPDATER.with(|runtime| runtime.current().is_some_and(Controller::automatically_checks))
}

pub fn set_automatically_checks(_mtm: MainThreadMarker, on: bool) -> Result<(), &'static str> {
    UPDATER.with(|runtime| {
        let controller = runtime.current().ok_or(UNAVAILABLE)?;
        if on && controller.gate.product_staging() {
            return Err(UNAVAILABLE);
        }
        controller.set_automatically_checks(on);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_or_malformed_update_key_and_insecure_policy() {
        let key = STANDARD.encode([42; 32]);
        assert!(valid_key(&key));
        for key in ["", "not-base64", &STANDARD.encode([1; 16]), &STANDARD.encode([0; 32]), &format!(" {key}")] {
            assert!(!valid_key(key));
        }
        let lookup = |name: &str| {
            POLICIES
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, on)| f64::from(u8::from(*on)))
                .or_else(|| (name == "SUSignedFeedFailureExpirationInterval").then_some(0.0))
        };
        assert!(valid_policy(lookup));
        for &(name, on) in POLICIES {
            assert!(!valid_policy(|key| if key == name { None } else { lookup(key) }));
            assert!(!valid_policy(|key| if key == name { Some(f64::from(u8::from(!on))) } else { lookup(key) }));
        }
        assert!(!valid_policy(|key| if key == "SUSignedFeedFailureExpirationInterval" {
            Some(86400.0)
        } else {
            lookup(key)
        }));
        assert!(!valid_policy(|key| if key == "SURequireSignedFeed" { Some(f64::NAN) } else { lookup(key) }));
        assert!(production_install_enabled());
        assert!(!production_allowed(APP_ID, true));
        assert!(!production_allowed("unexpected", false));
        // Test binaries never start a production session, even with real configuration.
        assert!(!production_allowed(APP_ID, false));
    }

    #[test]
    fn the_updater_expects_what_the_build_packs() {
        let script = include_str!("../../../scripts/sparkle.sh");
        for line in [format!("SPARKLE_VERSION={SPARKLE_VERSION}"), format!("SPARKLE_FEED_URL={FEED}")] {
            assert!(script.lines().any(|one| one == line), "{line}");
        }
    }

    #[test]
    fn starts_once_and_termination_does_not_destroy_the_controller() {
        let runtime = Runtime::new();
        assert_eq!(runtime.initialize(|| Ok(42)), Ok(()));
        assert_eq!(runtime.initialize(|| panic!("must not restart")), Ok(()));
        assert_eq!(runtime.current(), Some(&42));
        runtime.stop();
        assert_eq!(runtime.current(), None);
        assert_eq!(runtime.controller.get(), Some(&42));
        assert_eq!(runtime.initialize(|| panic!("must not start while terminating")), Err(UNAVAILABLE));

        let failed = Runtime::<u8>::new();
        assert_eq!(failed.initialize(|| Err("missing framework")), Err("missing framework"));
        assert_eq!(failed.initialize(|| panic!("must not retry a failed startup")), Err(UNAVAILABLE));
        assert!(failed.current().is_none());
    }

    #[test]
    fn missing_framework_or_escaping_framework_links_are_not_loaded() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().canonicalize().unwrap().join("LiveWall.app");
        let parent = app.join("Contents/Frameworks");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::create_dir(&outside).unwrap();
        assert!(framework_location(&app).is_none());
        let root = parent.join("Sparkle.framework");
        symlink(&outside, &root).unwrap();
        assert!(framework_location(&app).is_none());
        std::fs::remove_file(&root).unwrap();
        let version = root.join("Versions/B");
        std::fs::create_dir_all(&version).unwrap();
        symlink("B", root.join("Versions/Current")).unwrap();
        std::fs::write(outside.join("Sparkle"), "not a framework").unwrap();
        symlink(outside.join("Sparkle"), version.join("Sparkle")).unwrap();
        assert!(framework_location(&app).is_none());
        std::fs::remove_file(version.join("Sparkle")).unwrap();
        std::fs::write(version.join("Sparkle"), "fixture").unwrap();
        assert_eq!(framework_location(&app).unwrap(), (root, version.join("Sparkle")));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn disposable_hosts_cannot_use_production_identifiers_paths_or_remote_feeds() {
        let temp = Path::new("/private/tmp");
        let app = temp.join("livewall-updater-qa.123/Host.app");
        let id = format!("{QA_ID}unique-123");
        assert!(qa_location(&app, &id, temp));
        assert!(!qa_location(&app, APP_ID, temp));
        assert!(!qa_location(&app, QA_ID, temp));
        assert!(!qa_location(Path::new("/Applications/LiveWall.app"), &id, temp));
        assert!(qa_feed("http://127.0.0.1:23124/feed/appcast.xml"));
        for url in [
            FEED,
            "http://localhost:80/feed",
            "http://127.0.0.1.example:80/feed",
            "http://127.0.0.1:0/feed",
            "http://127.0.0.1:99999/feed",
            "http://127.0.0.1:80@evil/feed",
            "http://127.0.0.1:80/feed?redirect=x",
            "http://127.0.0.1:80/feed#x",
        ] {
            assert!(!qa_feed(url), "{url}");
        }
    }
}
