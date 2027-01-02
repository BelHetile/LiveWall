//! The windows of Sparkle 2.11.1 with a few additions: only a signed offer of a published release is shown, the user
//! agrees to the restart before the download, and changes are held back while the update is installed. An update found
//! by itself waits until the user is in `LiveWall`.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message as _, define_class, extern_protocol, msg_send, sel,
};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
use objc2_foundation::{NSBundle, NSDictionary, NSError, NSLocalizedDescriptionKey, NSRunLoop, NSString, NSURL};

use super::{Mode, UNAVAILABLE};
use crate::app::{self, UpdateReadiness, UpdateReservation};
use crate::i18n::{text, tr, trf};
use crate::ui::ask;
use crate::update_plan::{Flow, OfferConsent, UpdateIdentity};

#[path = "fresh_offer.rs"]
mod fresh_offer;
#[cfg(feature = "staging-support")]
use fresh_offer::StageArchiveListing;
use fresh_offer::{ArchiveCommitment, MAX_ARCHIVE_BYTES, strict_hex};

// SPUUserUpdateChoice and SPUUserUpdateStage are NSInteger, not int/BOOL.
// Skip leaves this version out of later automatic checks when it answers an offer. It cancels an update that is ready.
const SKIP: isize = 0;
const INSTALL: isize = 1;
const DISMISS: isize = 2;
const OFFERED: isize = 0;
const RESUMED: &str = "An earlier update was canceled. Check for updates again to install it.";
const READY_TITLE: &str = "Ready to Install";
const READY_NOTE: &str = "The update is downloaded and checked. LiveWall will reopen by itself.";
const CANCEL_TITLE: &str = "Cancel Update";
const INSTALL_TITLE: &str = "Install and Relaunch";
const BLOCKED_TITLE: &str = "Update Status";
const INVALID_BUILD: &str = "The update could not be verified. Try again later.";
const CONFIRM_TITLE: &str = "Install LiveWall %@ and restart?";
const CONFIRM_NOTE: &str =
    "LiveWall downloads the update, installs it and reopens by itself. You can cancel during the download.";
const CONFIRM_INSTALL: &str = "Install & Restart Now";

fn build_number(value: &str) -> Option<u64> {
    let number = value.parse::<u64>().ok()?;
    (number != 0 && value == number.to_string()).then_some(number)
}

fn build_pair(current: &str, target: &str) -> Option<(u64, u64)> {
    let current = build_number(current)?;
    let target = build_number(target)?;
    (target > current).then_some((current, target))
}

fn offered_build(item: &AnyObject) -> Option<(u64, u64)> {
    let current = super::string(&NSBundle::mainBundle(), "CFBundleVersion")?;
    let target: Option<Retained<NSString>> = unsafe { msg_send![item, versionString] };
    build_pair(&current, &target?.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TargetProof {
    cdhash: [u8; 20],
    executable: [u8; 32],
}

fn target_proof(status: isize, cdhash: &str, executable: &str) -> Option<TargetProof> {
    // SPUAppcastSigningValidationStatusSucceeded is NSInteger 1. Skipped and
    // failed feeds cannot authenticate custom fields, even if they parse.
    if status != 1 {
        return None;
    }
    Some(TargetProof { cdhash: strict_hex(cdhash)?, executable: strict_hex(executable)? })
}

const PRODUCTION_RELEASES: &str = "https://github.com/BelHetile/LiveWall/releases";
const MAX_PRODUCTION_BUILD: u64 = 999_999_999_999_999_999;

fn production_version(value: &str) -> Option<[u32; 3]> {
    fn component(value: &str) -> Option<u32> {
        if value.is_empty() || value.len() > 9 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number = value.parse::<u32>().ok()?;
        (value == number.to_string()).then_some(number)
    }
    let mut components = value.split('.');
    let result = [component(components.next()?)?, component(components.next()?)?, component(components.next()?)?];
    components.next().is_none().then_some(result)
}

/// Check both the signed item strings and Sparkle's public parsed URL values.
/// No authority, percent-escape, query, fragment, tag or filename aliases are
/// accepted. The normal signed ZIP may redirect through GitHub's asset CDN.
struct ProductionListing<'a> {
    current_version: &'a str,
    version: &'a str,
    signed_version: &'a str,
    file_url: &'a str,
    signed_file_url: &'a str,
    info_url: Option<&'a str>,
    signed_info_url: Option<&'a str>,
    release_notes: Option<&'a str>,
    full_release_notes: Option<&'a str>,
    install_type: &'a str,
    enclosure_type: &'a str,
    delta: bool,
    length: u64,
    signed_length: &'a str,
    description: Option<&'a str>,
    description_format: Option<&'a str>,
}

impl ProductionListing<'_> {
    fn valid(&self) -> bool {
        let Some(current) = production_version(self.current_version) else { return false };
        let Some(target) = production_version(self.version) else { return false };
        if target <= current || self.signed_version != self.version {
            return false;
        }
        let tag = format!("v{}", self.version);
        let asset = format!("{PRODUCTION_RELEASES}/download/{tag}/LiveWall-macOS.zip");
        let info = format!("{PRODUCTION_RELEASES}/tag/{tag}");
        let description = format!("LiveWall {}. Full release notes are available on the release page.", self.version);
        self.file_url == asset
            && self.signed_file_url == asset
            && self.info_url == Some(info.as_str())
            && self.signed_info_url == Some(info.as_str())
            && self.release_notes.is_none()
            && self.full_release_notes.is_none()
            && self.install_type == "application"
            && self.enclosure_type == "application/octet-stream"
            && !self.delta
            && (1..=MAX_ARCHIVE_BYTES).contains(&self.length)
            && self.signed_length == self.length.to_string()
            && self.description == Some(description.as_str())
            && self.description_format == Some("plain-text")
    }
}

fn property_string(properties: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<String> {
    properties.objectForKey(&NSString::from_str(key))?.downcast::<NSString>().ok().map(|value| value.to_string())
}

fn url_string(url: Option<Retained<NSURL>>) -> Option<String> {
    url.and_then(|url| url.absoluteString()).as_deref().map(ToString::to_string)
}

fn production_listing(
    item: &AnyObject,
    properties: &NSDictionary<NSString, AnyObject>,
    current: &str,
) -> Option<ArchiveCommitment> {
    let enclosure = properties.objectForKey(&NSString::from_str("enclosure"))?.downcast::<NSDictionary>().ok()?;
    // Objective-C generic parameters are not runtime type identity. Downcast
    // the actual dictionary class, then independently check each value.
    let enclosure_string = |key| {
        let key = NSString::from_str(key);
        let key: &AnyObject = key.as_ref();
        enclosure.objectForKey(key)?.downcast::<NSString>().ok().map(|value| value.to_string())
    };
    // A regular full replacement only. Sparkle's delta fallback does not
    // redispatch the fresh offer delegate. Reject even an empty alternate list
    // and a legacy signature, rather than allowing a second archive choice.
    let deltas: Option<Retained<NSDictionary>> = unsafe { msg_send![item, deltaUpdates] };
    let dsa = NSString::from_str("sparkle:dsaSignature");
    let dsa_key: &AnyObject = dsa.as_ref();
    if deltas.is_some()
        || properties.objectForKey(&NSString::from_str("sparkle:deltas")).is_some()
        || enclosure.objectForKey(dsa_key).is_some()
    {
        return None;
    }
    let version: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
    let file: Option<Retained<NSURL>> = unsafe { msg_send![item, fileURL] };
    let info: Option<Retained<NSURL>> = unsafe { msg_send![item, infoURL] };
    let release: Option<Retained<NSURL>> = unsafe { msg_send![item, releaseNotesURL] };
    let full: Option<Retained<NSURL>> = unsafe { msg_send![item, fullReleaseNotesURL] };
    let description: Option<Retained<NSString>> = unsafe { msg_send![item, itemDescription] };
    let format: Option<Retained<NSString>> = unsafe { msg_send![item, itemDescriptionFormat] };
    let install_type: Option<Retained<NSString>> = unsafe { msg_send![item, installationType] };
    let length: u64 = unsafe { msg_send![item, contentLength] };
    let delta: bool = unsafe { msg_send![item, isDeltaUpdate] };
    let informational: bool = unsafe { msg_send![item, isInformationOnlyUpdate] };
    let archive_url = url_string(file)?;
    if informational
        || !(ProductionListing {
            current_version: current,
            version: &version?.to_string(),
            signed_version: &property_string(properties, "sparkle:shortVersionString")?,
            file_url: &archive_url,
            signed_file_url: &enclosure_string("url")?,
            info_url: url_string(info).as_deref(),
            signed_info_url: property_string(properties, "link").as_deref(),
            release_notes: release.as_ref().map(|_| "present"),
            full_release_notes: full.as_ref().map(|_| "present"),
            install_type: &install_type?.to_string(),
            enclosure_type: &enclosure_string("type")?,
            delta,
            length,
            signed_length: &enclosure_string("length")?,
            description: description.as_deref().map(ToString::to_string).as_deref(),
            description_format: format.as_deref().map(ToString::to_string).as_deref(),
        })
        .valid()
    {
        return None;
    }
    ArchiveCommitment::parse(
        archive_url,
        length,
        &property_string(properties, "livewall:archiveSHA256")?,
        &enclosure_string("sparkle:edSignature")?,
    )
}

fn production_offer(item: &AnyObject, builds: (u64, u64)) -> Option<UpdateIdentity> {
    let source = app::production_update_source()?;
    if source.build != builds.0 || builds.1 > MAX_PRODUCTION_BUILD {
        return None;
    }
    let status: isize = unsafe { msg_send![item, signingValidationStatus] };
    if status != 1 {
        return None;
    }
    let properties: Option<Retained<NSDictionary<NSString, AnyObject>>> =
        unsafe { msg_send![item, propertiesDictionary] };
    let properties = properties?;
    if build_number(&property_string(&properties, "sparkle:version")?) != Some(builds.1) {
        return None;
    }
    let proof = target_proof(
        status,
        &property_string(&properties, "livewall:bundleCDHash")?,
        &property_string(&properties, "livewall:executableSHA256")?,
    )?;
    production_listing(item, &properties, &source.short_version)?;
    let identity = UpdateIdentity {
        from_build: source.build,
        target_build: builds.1,
        from_cdhash: source.cdhash,
        target_cdhash: proof.cdhash,
        from_executable: source.executable,
        target_executable: proof.executable,
    };
    identity.valid().then_some(identity)
}

#[cfg(feature = "staging-support")]
fn staging_offer(item: &AnyObject, builds: (u64, u64)) -> Result<UpdateIdentity, &'static str> {
    let profile = crate::staging::active_profile().ok_or("profile-missing")?;
    profile.verify_current().map_err(|_| "current-profile-proof")?;
    let current = profile.identity();
    if builds != (current.from_build, current.target_build) || current.current_build != current.from_build {
        return Err("profile-build-pair");
    }
    let file: Option<Retained<NSURL>> = unsafe { msg_send![item, fileURL] };
    let info: Option<Retained<NSURL>> = unsafe { msg_send![item, infoURL] };
    let release: Option<Retained<NSURL>> = unsafe { msg_send![item, releaseNotesURL] };
    let full: Option<Retained<NSURL>> = unsafe { msg_send![item, fullReleaseNotesURL] };
    let description: Option<Retained<NSString>> = unsafe { msg_send![item, itemDescription] };
    let format: Option<Retained<NSString>> = unsafe { msg_send![item, itemDescriptionFormat] };
    let install_type: Retained<NSString> = unsafe { msg_send![item, installationType] };
    let expected_archive =
        format!("{}/update.zip", current.feed.strip_suffix("/appcast.xml").ok_or("profile-feed-shape")?);
    if file.and_then(|url| url.absoluteString()).as_deref().map(ToString::to_string).as_deref()
        != Some(expected_archive.as_str())
    {
        return Err("archive-url");
    }
    if info.is_some() || release.is_some() || full.is_some() {
        return Err("external-release-link");
    }
    if install_type.to_string() != "application" {
        return Err("installation-type");
    }
    if let Some(value) = &description {
        if value.to_string() != "Disposable local full-product staging fixture." {
            return Err("description-text");
        }
        if format.as_deref().map(ToString::to_string).as_deref() != Some("plain-text") {
            return Err("description-format");
        }
    }
    let status: isize = unsafe { msg_send![item, signingValidationStatus] };
    if status != 1 {
        return Err("appcast-signature-status");
    }
    let properties: Retained<NSDictionary<NSString, AnyObject>> = unsafe { msg_send![item, propertiesDictionary] };
    let field = |key| {
        properties.objectForKey(&NSString::from_str(key))?.downcast::<NSString>().ok().map(|value| value.to_string())
    };
    let cdhash = field("livewall:bundleCDHash").ok_or("target-cdhash-field")?;
    let executable = field("livewall:executableSHA256").ok_or("target-executable-field")?;
    let proof = target_proof(status, &cdhash, &executable).ok_or("target-digest-format")?;
    Ok(UpdateIdentity {
        from_build: builds.0,
        target_build: builds.1,
        from_cdhash: strict_hex(&current.bundle_cdhash).ok_or("source-cdhash-format")?,
        target_cdhash: proof.cdhash,
        from_executable: strict_hex(&current.executable_sha256).ok_or("source-executable-format")?,
        target_executable: proof.executable,
    })
}

#[cfg(feature = "staging-support")]
fn staging_fresh_offer(item: &AnyObject, builds: (u64, u64)) -> Option<UpdateIdentity> {
    let profile = crate::staging::active_profile()?;
    profile.verify_current().ok()?;
    let source = profile.identity().clone();
    if source.offer_policy != crate::staging::OfferPolicy::FreshArchiveV1
        || builds != (9001, 9002)
        || builds != (source.from_build, source.target_build)
        || source.current_build != source.from_build
        || super::string(&NSBundle::mainBundle(), "CFBundleShortVersionString").as_deref() != Some("9.0.1")
    {
        return None;
    }
    let status: isize = unsafe { msg_send![item, signingValidationStatus] };
    let properties: Option<Retained<NSDictionary<NSString, AnyObject>>> =
        unsafe { msg_send![item, propertiesDictionary] };
    let properties = properties?;
    let proof = target_proof(
        status,
        &property_string(&properties, "livewall:bundleCDHash")?,
        &property_string(&properties, "livewall:executableSHA256")?,
    )?;
    let enclosure = properties.objectForKey(&NSString::from_str("enclosure"))?.downcast::<NSDictionary>().ok()?;
    let enclosure_string = |key| {
        let key = NSString::from_str(key);
        let key: &AnyObject = key.as_ref();
        enclosure.objectForKey(key)?.downcast::<NSString>().ok().map(|value| value.to_string())
    };
    // This fixture emits exactly four raw enclosure attributes. Reject DSA,
    // extra archive choices, and even explicit default-install type aliases.
    let enclosure_count: usize = unsafe { msg_send![&*enclosure, count] };
    let deltas: Option<Retained<NSDictionary>> = unsafe { msg_send![item, deltaUpdates] };
    let delta: bool = unsafe { msg_send![item, isDeltaUpdate] };
    let informational: bool = unsafe { msg_send![item, isInformationOnlyUpdate] };
    let version: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
    let file: Option<Retained<NSURL>> = unsafe { msg_send![item, fileURL] };
    let info: Option<Retained<NSURL>> = unsafe { msg_send![item, infoURL] };
    let release: Option<Retained<NSURL>> = unsafe { msg_send![item, releaseNotesURL] };
    let full: Option<Retained<NSURL>> = unsafe { msg_send![item, fullReleaseNotesURL] };
    let description: Option<Retained<NSString>> = unsafe { msg_send![item, itemDescription] };
    let format: Option<Retained<NSString>> = unsafe { msg_send![item, itemDescriptionFormat] };
    let install_type: Option<Retained<NSString>> = unsafe { msg_send![item, installationType] };
    let length: u64 = unsafe { msg_send![item, contentLength] };
    let alternate = enclosure_count != 4
        || deltas.is_some()
        || delta
        || informational
        || info.is_some()
        || release.is_some()
        || full.is_some()
        || ["link", "sparkle:deltas", "sparkle:releaseNotesLink", "sparkle:fullReleaseNotesLink"]
            .iter()
            .any(|key| properties.objectForKey(&NSString::from_str(key)).is_some());
    StageArchiveListing {
        feed: &source.feed,
        status,
        parsed_build: builds.1,
        signed_build: &property_string(&properties, "sparkle:version")?,
        version: &version?.to_string(),
        signed_version: &property_string(&properties, "sparkle:shortVersionString")?,
        file_url: &url_string(file)?,
        signed_url: &enclosure_string("url")?,
        length,
        signed_length: &enclosure_string("length")?,
        install_type: &install_type?.to_string(),
        enclosure_type: &enclosure_string("type")?,
        alternate,
        description: &description?.to_string(),
        description_format: &format?.to_string(),
        sha256: &property_string(&properties, "livewall:archiveSHA256")?,
        signature: &enclosure_string("sparkle:edSignature")?,
    }
    .commitment()?;
    let identity = UpdateIdentity {
        from_build: source.from_build,
        target_build: builds.1,
        from_cdhash: strict_hex(&source.bundle_cdhash)?,
        target_cdhash: proof.cdhash,
        from_executable: strict_hex(&source.executable_sha256)?,
        target_executable: proof.executable,
    };
    identity.valid().then_some(identity)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    App(UpdateReservation),
    #[cfg(feature = "test-support")]
    Disposable,
}

/// Which update this check offers, and whether changes are held back for it.
pub(super) struct Gate {
    mode: Mode,
    flow: RefCell<Flow<Token>>,
    offer: RefCell<OfferConsent>,
    #[cfg(feature = "test-support")]
    test_ready: Cell<bool>,
}

impl Gate {
    pub fn new(mode: Mode) -> Rc<Self> {
        Rc::new(Self {
            mode,
            flow: RefCell::default(),
            offer: RefCell::default(),
            #[cfg(feature = "test-support")]
            test_ready: Cell::new(true),
        })
    }

    pub fn begin(&self) {
        self.offer.borrow_mut().replace(None);
        let left = self.flow.borrow_mut().begin();
        release(left);
    }

    /// The check is over. Whatever it held back goes on, also after an error or a cancelled download.
    pub fn finish(&self) {
        self.offer.borrow_mut().replace(None);
        let held = self.flow.borrow_mut().finish();
        release(held);
    }

    pub fn product_staging(&self) -> bool {
        match self.mode {
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => true,
            _ => false,
        }
    }

    /// The minimal test host has no library and no release feed.
    fn product_install(&self) -> bool {
        match self.mode {
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => false,
            _ => true,
        }
    }

    /// Sparkle asks this for every offer it is going to show.
    pub fn validate_offer(&self, item: &AnyObject) -> Result<(), &'static str> {
        self.offer.borrow_mut().replace(None);
        if self.product_install() {
            let identity = self.identity(item)?;
            self.offer.borrow_mut().replace(Some(identity));
        }
        Ok(())
    }

    fn identity(&self, item: &AnyObject) -> Result<UpdateIdentity, &'static str> {
        let builds = offered_build(item).ok_or(INVALID_BUILD)?;
        match self.mode {
            Mode::Production => production_offer(item, builds).ok_or(INVALID_BUILD),
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => {
                match crate::staging::active_profile().map(|profile| profile.identity().offer_policy) {
                    Some(crate::staging::OfferPolicy::Baseline) => staging_offer(item, builds).map_err(|category| {
                        tracing::warn!(category, "isolated staging offer refused");
                        INVALID_BUILD
                    }),
                    Some(crate::staging::OfferPolicy::FreshArchiveV1) => {
                        staging_fresh_offer(item, builds).ok_or(INVALID_BUILD)
                    }
                    None => Err(UNAVAILABLE),
                }
            }
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => Err(UNAVAILABLE),
        }
    }

    /// The user agrees before the download, so that nothing has to be asked when it is over.
    fn confirm(&self, item: &AnyObject) -> Result<bool, &'static str> {
        if !self.product_install() {
            return Ok(true);
        }
        // Everything else has time until the download is over.
        if app::update_readiness() == UpdateReadiness::Recovery {
            return Err(UpdateReadiness::Recovery.message());
        }
        let Some(mtm) = MainThreadMarker::new() else { return Ok(false) };
        let version: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
        let version = version.map(|version| version.to_string()).unwrap_or_default();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&trf(CONFIRM_TITLE, &[text(version)])));
        alert.setInformativeText(&NSString::from_str(&tr(CONFIRM_NOTE)));
        alert.addButtonWithTitle(&NSString::from_str(&tr(CONFIRM_INSTALL)));
        let cancel = alert.addButtonWithTitle(&NSString::from_str(&tr("Cancel")));
        cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        Ok(ask(&alert) == NSAlertFirstButtonReturn)
    }

    /// Holds back changes for the last step.
    fn reserve(&self) -> Result<(), &'static str> {
        let token = match self.mode {
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => {
                if !self.test_ready.get() {
                    return Err(UpdateReadiness::Busy.message());
                }
                Token::Disposable
            }
            _ => {
                let identity = self.offer.borrow().authorized().ok_or(RESUMED)?;
                let token = app::reserve_update(identity).map_err(UpdateReadiness::message)?;
                if self.offer.borrow().authorized() != Some(identity) {
                    app::release_update(token);
                    return Err(RESUMED);
                }
                self.offer.borrow_mut().replace(None);
                Token::App(token)
            }
        };
        self.flow.borrow_mut().hold(token);
        Ok(())
    }

    #[cfg(feature = "test-support")]
    pub fn set_test_ready(&self, ready: bool) -> bool {
        if !matches!(self.mode, Mode::DisposableTest) {
            return false;
        }
        self.test_ready.set(ready);
        true
    }
}

fn release(token: Option<Token>) {
    if let Some(Token::App(token)) = token {
        app::release_update(token);
    }
}

pub(super) fn set_error(error: *mut *mut NSError, reason: &str) {
    if error.is_null() {
        return;
    }
    let description = NSString::from_str(&tr(reason));
    let description: &AnyObject = description.as_ref();
    let info: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&[unsafe { NSLocalizedDescriptionKey }], &[description]);
    // NSError ** follows the ordinary autoreleased out-parameter convention.
    let value =
        unsafe { NSError::errorWithDomain_code_userInfo(&NSString::from_str("LiveWall.Update"), 1, Some(&info)) };
    unsafe { error.write(Retained::autorelease_ptr(value)) };
}

/// Sparkle calls from a block of the main queue. While a question runs inside of such a block, the rest of the queue
/// stands still, also what the update waits for. So every question is asked from the run loop.
fn soon(ask: impl Fn(MainThreadMarker) + 'static) {
    let ask = RcBlock::new(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            ask(mtm);
        }
    });
    unsafe { NSRunLoop::mainRunLoop().performBlock(&ask) };
}

fn warning(reason: &'static str) {
    soon(move |mtm| {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&tr(BLOCKED_TITLE)));
        alert.setInformativeText(&NSString::from_str(&tr(reason)));
        alert.addButtonWithTitle(&NSString::from_str(&tr("OK")));
        let _ = ask(&alert);
    });
}

/// The last question before the restart. It comes again with the reason as long as something is still going on.
fn ask_to_install(gate: Rc<Gate>, generation: u64, note: &'static str, reply: RcBlock<dyn Fn(isize)>) {
    soon(move |mtm| {
        if !gate.flow.borrow().current(generation) {
            return;
        }
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&tr(READY_TITLE)));
        alert.setInformativeText(&NSString::from_str(&tr(note)));
        alert.addButtonWithTitle(&NSString::from_str(&tr(INSTALL_TITLE)));
        let cancel = alert.addButtonWithTitle(&NSString::from_str(&tr(CANCEL_TITLE)));
        cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        let install = ask(&alert) == NSAlertFirstButtonReturn;
        if !gate.flow.borrow().current(generation) {
            return;
        }
        if !install {
            return reply.call((SKIP,));
        }
        match gate.reserve() {
            Ok(()) => reply.call((INSTALL,)),
            Err(reason) => ask_to_install(Rc::clone(&gate), generation, reason, reply.clone()),
        }
    });
}

extern_protocol!(
    /// The non-deprecated public selectors from SPUUserDriver.h (2.11.1).
    /// # Safety
    /// All calls run on the main thread, and block argument and NSInteger/BOOL
    /// encodings match the pinned public interface.
    #[allow(clippy::missing_safety_doc, reason = "objc2 protocol expansion hides Safety section")]
    pub(super) unsafe trait SPUUserDriver: NSObjectProtocol {
        #[unsafe(method(showUpdatePermissionRequest:reply:))]
        fn permission(&self, request: &AnyObject, reply: &DynBlock<dyn Fn(*mut AnyObject)>);
        #[unsafe(method(showUserInitiatedUpdateCheckWithCancellation:))]
        fn checking(&self, cancel: &DynBlock<dyn Fn()>);
        #[unsafe(method(showUpdateFoundWithAppcastItem:state:reply:))]
        fn found(&self, item: &AnyObject, state: &AnyObject, reply: &DynBlock<dyn Fn(isize)>);
        #[unsafe(method(showUpdateReleaseNotesWithDownloadData:))]
        fn release_notes(&self, data: &AnyObject);
        #[unsafe(method(showUpdateReleaseNotesFailedToDownloadWithError:))]
        fn release_notes_error(&self, error: &NSError);
        #[unsafe(method(showUpdateNotFoundWithError:acknowledgement:))]
        fn not_found(&self, error: &NSError, acknowledgement: &DynBlock<dyn Fn()>);
        #[unsafe(method(showUpdaterError:acknowledgement:))]
        fn error(&self, error: &NSError, acknowledgement: &DynBlock<dyn Fn()>);
        #[unsafe(method(showDownloadInitiatedWithCancellation:))]
        fn download(&self, cancel: &DynBlock<dyn Fn()>);
        #[unsafe(method(showDownloadDidReceiveExpectedContentLength:))]
        fn expected(&self, length: u64);
        #[unsafe(method(showDownloadDidReceiveDataOfLength:))]
        fn received(&self, length: u64);
        #[unsafe(method(showDownloadDidStartExtractingUpdate))]
        fn extracting(&self);
        #[unsafe(method(showExtractionReceivedProgress:))]
        fn progress(&self, progress: f64);
        #[unsafe(method(showReadyToInstallAndRelaunch:))]
        fn ready(&self, reply: &DynBlock<dyn Fn(isize)>);
        #[unsafe(method(showInstallingUpdateWithApplicationTerminated:retryTerminatingApplication:))]
        fn installing(&self, terminated: bool, retry: &DynBlock<dyn Fn()>);
        #[unsafe(method(showUpdateInstalledAndRelaunched:acknowledgement:))]
        fn installed(&self, relaunched: bool, acknowledgement: &DynBlock<dyn Fn()>);
        #[unsafe(method(dismissUpdateInstallation))]
        fn dismiss(&self);
        #[unsafe(method(showUpdateInFocus))]
        #[optional]
        fn focus(&self);
    }
);

pub(super) struct DriverIvars {
    standard: Retained<AnyObject>,
    // Sparkle keeps only a weak reference.
    _reminder: Retained<Reminder>,
    gate: Rc<Gate>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DriverIvars]
    pub(super) struct UserDriver;

    unsafe impl NSObjectProtocol for UserDriver {}

    unsafe impl SPUUserDriver for UserDriver {
        #[unsafe(method(showUpdatePermissionRequest:reply:))]
        fn permission(&self, request: &AnyObject, reply: &DynBlock<dyn Fn(*mut AnyObject)>) {
            unsafe { msg_send![&*self.ivars().standard, showUpdatePermissionRequest: request, reply: reply] }
        }
        #[unsafe(method(showUserInitiatedUpdateCheckWithCancellation:))]
        fn checking(&self, cancel: &DynBlock<dyn Fn()>) {
            unsafe { msg_send![&*self.ivars().standard, showUserInitiatedUpdateCheckWithCancellation: cancel] }
        }
        #[unsafe(method(showUpdateFoundWithAppcastItem:state:reply:))]
        fn found(&self, item: &AnyObject, state: &AnyObject, reply: &DynBlock<dyn Fn(isize)>) {
            self.show_offer(item, state, reply);
        }
        #[unsafe(method(showUpdateReleaseNotesWithDownloadData:))]
        fn release_notes(&self, data: &AnyObject) {
            unsafe { msg_send![&*self.ivars().standard, showUpdateReleaseNotesWithDownloadData: data] }
        }
        #[unsafe(method(showUpdateReleaseNotesFailedToDownloadWithError:))]
        fn release_notes_error(&self, error: &NSError) {
            unsafe { msg_send![&*self.ivars().standard, showUpdateReleaseNotesFailedToDownloadWithError: error] }
        }
        #[unsafe(method(showUpdateNotFoundWithError:acknowledgement:))]
        fn not_found(&self, error: &NSError, acknowledgement: &DynBlock<dyn Fn()>) {
            unsafe {
                let () = msg_send![&*self.ivars().standard, showUpdateNotFoundWithError: error, acknowledgement: acknowledgement];
            }
        }
        #[unsafe(method(showUpdaterError:acknowledgement:))]
        fn error(&self, error: &NSError, acknowledgement: &DynBlock<dyn Fn()>) {
            unsafe { msg_send![&*self.ivars().standard, showUpdaterError: error, acknowledgement: acknowledgement] }
        }
        #[unsafe(method(showDownloadInitiatedWithCancellation:))]
        fn download(&self, cancel: &DynBlock<dyn Fn()>) {
            unsafe { msg_send![&*self.ivars().standard, showDownloadInitiatedWithCancellation: cancel] }
        }
        #[unsafe(method(showDownloadDidReceiveExpectedContentLength:))]
        fn expected(&self, length: u64) {
            unsafe { msg_send![&*self.ivars().standard, showDownloadDidReceiveExpectedContentLength: length] }
        }
        #[unsafe(method(showDownloadDidReceiveDataOfLength:))]
        fn received(&self, length: u64) {
            unsafe { msg_send![&*self.ivars().standard, showDownloadDidReceiveDataOfLength: length] }
        }
        #[unsafe(method(showDownloadDidStartExtractingUpdate))]
        fn extracting(&self) {
            unsafe { msg_send![&*self.ivars().standard, showDownloadDidStartExtractingUpdate] }
        }
        #[unsafe(method(showExtractionReceivedProgress:))]
        fn progress(&self, progress: f64) {
            unsafe { msg_send![&*self.ivars().standard, showExtractionReceivedProgress: progress] }
        }
        #[unsafe(method(showReadyToInstallAndRelaunch:))]
        fn ready(&self, reply: &DynBlock<dyn Fn(isize)>) {
            self.show_final(reply);
        }
        #[unsafe(method(showInstallingUpdateWithApplicationTerminated:retryTerminatingApplication:))]
        fn installing(&self, terminated: bool, retry: &DynBlock<dyn Fn()>) {
            unsafe {
                let () = msg_send![&*self.ivars().standard, showInstallingUpdateWithApplicationTerminated: terminated, retryTerminatingApplication: retry];
            }
        }
        #[unsafe(method(showUpdateInstalledAndRelaunched:acknowledgement:))]
        fn installed(&self, relaunched: bool, acknowledgement: &DynBlock<dyn Fn()>) {
            unsafe {
                let () = msg_send![&*self.ivars().standard, showUpdateInstalledAndRelaunched: relaunched, acknowledgement: acknowledgement];
            }
        }
        #[unsafe(method(dismissUpdateInstallation))]
        fn dismiss(&self) {
            unsafe { msg_send![&*self.ivars().standard, dismissUpdateInstallation] }
        }
        #[unsafe(method(showUpdateInFocus))]
        fn focus(&self) {
            unsafe { msg_send![&*self.ivars().standard, showUpdateInFocus] }
        }
    }
);

impl UserDriver {
    pub fn new(
        mtm: MainThreadMarker,
        class: &objc2::runtime::AnyClass,
        gate: Rc<Gate>,
    ) -> Result<Retained<Self>, &'static str> {
        let methods = [
            sel!(initWithHostBundle:delegate:),
            sel!(showUpdatePermissionRequest:reply:),
            sel!(showUserInitiatedUpdateCheckWithCancellation:),
            sel!(showUpdateFoundWithAppcastItem:state:reply:),
            sel!(showUpdateReleaseNotesWithDownloadData:),
            sel!(showUpdateReleaseNotesFailedToDownloadWithError:),
            sel!(showUpdateNotFoundWithError:acknowledgement:),
            sel!(showUpdaterError:acknowledgement:),
            sel!(showDownloadInitiatedWithCancellation:),
            sel!(showDownloadDidReceiveExpectedContentLength:),
            sel!(showDownloadDidReceiveDataOfLength:),
            sel!(showDownloadDidStartExtractingUpdate),
            sel!(showExtractionReceivedProgress:),
            sel!(showReadyToInstallAndRelaunch:),
            sel!(showInstallingUpdateWithApplicationTerminated:retryTerminatingApplication:),
            sel!(showUpdateInstalledAndRelaunched:acknowledgement:),
            sel!(dismissUpdateInstallation),
            sel!(showUpdateInFocus),
        ];
        if methods.iter().any(|selector| !class.responds_to(*selector)) {
            return Err(UNAVAILABLE);
        }
        let allocated: objc2::rc::Allocated<AnyObject> = unsafe { msg_send![class, alloc] };
        let reminder = Reminder::new(mtm);
        let standard: Option<Retained<AnyObject>> = unsafe {
            msg_send![allocated, initWithHostBundle: &*NSBundle::mainBundle(),
                delegate: ProtocolObject::<dyn SPUStandardUserDriverDelegate>::from_ref(&*reminder)]
        };
        let standard = standard.ok_or(UNAVAILABLE)?;
        let this = Self::alloc(mtm).set_ivars(DriverIvars { standard, _reminder: reminder, gate });
        Ok(unsafe { msg_send![super(this), init] })
    }

    fn show_offer(&self, item: &AnyObject, user_state: &AnyObject, reply: &DynBlock<dyn Fn(isize)>) {
        let gate = self.ivars().gate.clone();
        let stage: isize = unsafe { msg_send![user_state, stage] };
        if stage != OFFERED {
            // An update prepared earlier would be installed when the app ends, without asking. Skip cancels it.
            reply.call((SKIP,));
            warning(RESUMED);
            return;
        }
        let Some(generation) = gate.flow.borrow().generation() else {
            reply.call((DISMISS,));
            return;
        };
        let ticket = if gate.product_install() {
            let ticket = gate.identity(item).ok().and_then(|identity| gate.offer.borrow().presented(identity));
            if ticket.is_none() {
                reply.call((SKIP,));
                warning(INVALID_BUILD);
                return;
            }
            ticket
        } else {
            None
        };
        let information_only: bool = unsafe { msg_send![item, isInformationOnlyUpdate] };
        let offered = item.retain();
        let reply = reply.copy();
        let answered = Cell::new(false);
        let guarded = RcBlock::new(move |choice: isize| {
            if answered.replace(true) || !gate.flow.borrow().current(generation) {
                return;
            }
            let choice = match choice {
                INSTALL if !information_only => match gate.confirm(&offered) {
                    Ok(true) => INSTALL,
                    Ok(false) => DISMISS,
                    Err(reason) => {
                        warning(reason);
                        DISMISS
                    }
                },
                SKIP => SKIP,
                _ => DISMISS,
            };
            // The question runs the event loop, the check can have ended meanwhile.
            if gate.flow.borrow().current(generation) {
                let accepted = choice != INSTALL || ticket.is_none_or(|ticket| gate.offer.borrow_mut().approve(ticket));
                reply.call((if accepted { choice } else { SKIP },));
            }
        });
        unsafe {
            let () = msg_send![&*self.ivars().standard, showUpdateFoundWithAppcastItem: item, state: user_state, reply: &*guarded];
        }
    }

    /// The update is downloaded, checked and prepared. The user has agreed to it already and is asked again only when
    /// something is still going on.
    fn show_final(&self, reply: &DynBlock<dyn Fn(isize)>) {
        let gate = &self.ivars().gate;
        let Some(generation) = gate.flow.borrow().generation() else {
            reply.call((SKIP,));
            return;
        };
        let mut note = READY_NOTE;
        if gate.product_install() {
            if gate.offer.borrow().authorized().is_none() {
                reply.call((SKIP,));
                warning(RESUMED);
                return;
            }
            match gate.reserve() {
                Ok(()) => return reply.call((INSTALL,)),
                Err(reason) => note = reason,
            }
        }
        // The window of Sparkle has no way to cancel at this step.
        let () = unsafe { msg_send![&*self.ivars().standard, dismissUpdateInstallation] };
        ask_to_install(Rc::clone(gate), generation, note, reply.copy());
    }
}

thread_local! {
    /// An update was found by itself, and the user has not seen the offer yet.
    static UNSEEN: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn unseen() -> bool {
    UNSEEN.get()
}

fn set_unseen(unseen: bool) {
    if UNSEEN.replace(unseen) != unseen {
        // Sparkle calls this from inside its own work, and the app may be in use.
        DispatchQueue::main().exec_async(crate::ui::updates::offer_changed);
    }
}

extern_protocol!(
    /// The optional methods of `SPUStandardUserDriverDelegate` (2.11.1) for updates found by themselves.
    /// # Safety
    /// All calls run on the main thread; the types match the pinned public interface.
    #[allow(clippy::missing_safety_doc, reason = "objc2 protocol expansion hides Safety section")]
    unsafe trait SPUStandardUserDriverDelegate: NSObjectProtocol {
        #[unsafe(method(supportsGentleScheduledUpdateReminders))]
        #[optional]
        fn gentle(&self) -> bool;
        #[unsafe(method(standardUserDriverShouldHandleShowingScheduledUpdate:andInImmediateFocus:))]
        #[optional]
        fn should_show(&self, item: &AnyObject, immediate: bool) -> bool;
        #[unsafe(method(standardUserDriverWillHandleShowingUpdate:forUpdate:state:))]
        #[optional]
        fn will_show(&self, handles: bool, item: &AnyObject, state: &AnyObject);
        #[unsafe(method(standardUserDriverDidReceiveUserAttentionForUpdate:))]
        #[optional]
        fn seen(&self, item: &AnyObject);
        #[unsafe(method(standardUserDriverWillFinishUpdateSession))]
        #[optional]
        fn finished(&self);
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Reminder;

    unsafe impl NSObjectProtocol for Reminder {}

    unsafe impl SPUStandardUserDriverDelegate for Reminder {
        #[unsafe(method(supportsGentleScheduledUpdateReminders))]
        fn gentle(&self) -> bool {
            true
        }
        // Sparkle would put its window behind the others or in front of another app. LiveWall shows it, see `unseen`.
        #[unsafe(method(standardUserDriverShouldHandleShowingScheduledUpdate:andInImmediateFocus:))]
        fn should_show(&self, _item: &AnyObject, _immediate: bool) -> bool {
            false
        }
        #[unsafe(method(standardUserDriverWillHandleShowingUpdate:forUpdate:state:))]
        fn will_show(&self, handles: bool, _item: &AnyObject, _state: &AnyObject) {
            set_unseen(!handles);
        }
        #[unsafe(method(standardUserDriverDidReceiveUserAttentionForUpdate:))]
        fn seen(&self, _item: &AnyObject) {
            set_unseen(false);
        }
        #[unsafe(method(standardUserDriverWillFinishUpdateSession))]
        fn finished(&self) {
            set_unseen(false);
        }
    }
);

impl Reminder {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_offer_policy_requires_same_exact_signed_release_and_parsed_urls() {
        let mut listing = ProductionListing {
            current_version: "2.3.0",
            version: "2.3.1",
            signed_version: "2.3.1",
            file_url: "https://github.com/BelHetile/LiveWall/releases/download/v2.3.1/LiveWall-macOS.zip",
            signed_file_url: "https://github.com/BelHetile/LiveWall/releases/download/v2.3.1/LiveWall-macOS.zip",
            info_url: Some("https://github.com/BelHetile/LiveWall/releases/tag/v2.3.1"),
            signed_info_url: Some("https://github.com/BelHetile/LiveWall/releases/tag/v2.3.1"),
            release_notes: None,
            full_release_notes: None,
            install_type: "application",
            enclosure_type: "application/octet-stream",
            delta: false,
            length: 1,
            signed_length: "1",
            description: Some("LiveWall 2.3.1. Full release notes are available on the release page."),
            description_format: Some("plain-text"),
        };
        assert!(listing.valid());
        listing.signed_file_url =
            "https://github.com:443/BelHetile/LiveWall/releases/download/v2.3.1/LiveWall-macOS.zip";
        assert!(!listing.valid());
        listing.signed_file_url = listing.file_url;
        listing.description_format = Some("html");
        assert!(!listing.valid());
        listing.description_format = Some("plain-text");
        listing.current_version = "2.3.1";
        assert!(!listing.valid());
        listing.current_version = "2.3.0";
        listing.delta = true;
        assert!(!listing.valid());
    }

    #[test]
    fn signed_target_proof_rejects_unsigned_invalid_and_noncanonical_digests() {
        let cdhash = "ab".repeat(20);
        let sha = "12".repeat(32);
        assert_eq!(target_proof(1, &cdhash, &sha), Some(TargetProof { cdhash: [0xab; 20], executable: [0x12; 32] }));
        for status in [-1, 0, 2, 3] {
            assert!(target_proof(status, &cdhash, &sha).is_none());
        }
        for invalid in ["00".repeat(20), cdhash.to_uppercase(), format!(" {cdhash}"), "ab".repeat(19), "gz".repeat(20)]
        {
            assert!(target_proof(1, &invalid, &sha).is_none());
        }
        assert!(target_proof(1, &cdhash, &sha[..62]).is_none());
    }

    #[test]
    fn offered_builds_must_be_canonical_positive_and_strictly_increasing() {
        assert_eq!(build_pair("114", "115"), Some((114, 115)));
        for (current, target) in [
            ("0", "1"),
            ("01", "2"),
            ("1", "1"),
            ("2", "1"),
            ("1", "+2"),
            ("1", "2.0"),
            ("1", " 2"),
            ("1", "18446744073709551616"),
        ] {
            assert_eq!(build_pair(current, target), None);
        }
    }
}

#[cfg(test)]
#[path = "driver_stress.rs"]
mod driver_stress;

#[cfg(test)]
#[path = "production_driver_stress.rs"]
mod production_driver_stress;
