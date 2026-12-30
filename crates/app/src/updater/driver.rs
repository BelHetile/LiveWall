//! Public Sparkle 2.11.1 user-driver adapter. Install consent and installer
//! lifecycle are distinct from an update check or a dismissed native window.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, extern_protocol, msg_send, sel};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
use objc2_foundation::{NSBundle, NSDictionary, NSError, NSLocalizedDescriptionKey, NSString, NSURL};

use super::{Mode, UNAVAILABLE};
use crate::app::{self, UpdateIdentity, UpdateReadiness, UpdateReservation};
use crate::i18n::{text, tr, trf};
use crate::update_identity::ProductionImage;

#[path = "fresh_offer.rs"]
mod fresh_offer;
#[cfg(feature = "staging-support")]
use fresh_offer::StageArchiveListing;
use fresh_offer::{ArchiveCommitment, FreshSelection, MAX_ARCHIVE_BYTES, strict_hex};

// SPUUserUpdateChoice and SPUUserUpdateStage are NSInteger, not int/BOOL.
const SKIP: isize = 0;
const INSTALL: isize = 1;
const DISMISS: isize = 2;
const UNCERTAIN: &str = "The prepared update could not be verified as stopped. Do not assume it has been cancelled.";
const READY_TITLE: &str = "Ready to Install";
const READY_NOTE: &str = "Install and relaunch LiveWall now, or request cancellation of the prepared update.";
const CANCEL_TITLE: &str = "Cancel Update";
const INSTALL_TITLE: &str = "Install and Relaunch";
const BLOCKED_TITLE: &str = "Update Status";
const INVALID_BUILD: &str = "The update build could not be verified.";
const CONFIRM_TITLE: &str = "Install build %@ and restart now?";
const CONFIRM_NOTE: &str = "You can cancel while downloading. After preparation starts, installation may finish when LiveWall quits and cannot be reliably cancelled.";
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

#[derive(PartialEq, Eq)]
struct ProductionCommitment {
    identity: UpdateIdentity,
    source: ProductionImage,
    archive: ArchiveCommitment,
}

fn production_offer(item: &AnyObject, builds: (u64, u64)) -> Option<ProductionCommitment> {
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
    let archive = production_listing(item, &properties, &source.short_version)?;
    let identity = UpdateIdentity {
        from_build: source.build,
        target_build: builds.1,
        from_cdhash: source.cdhash,
        target_cdhash: proof.cdhash,
        from_executable: source.executable,
        target_executable: proof.executable,
    };
    identity.valid().then_some(ProductionCommitment { identity, source, archive })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Offer {
    target_build: u64,
    identity: Option<UpdateIdentity>,
}

impl ProductionCommitment {
    fn offer(&self) -> Offer {
        Offer { target_build: self.identity.target_build, identity: Some(self.identity) }
    }
}

struct FreshOfferProof<C> {
    generation: u64,
    check: isize,
    // Retaining the selected item makes exact pointer identity meaningful:
    // a deallocated item's address cannot be recycled into a matching offer.
    item: Retained<AnyObject>,
    commitment: C,
}

impl<C: Eq> FreshOfferProof<C> {
    fn matches(&self, generation: u64, check: isize, item: &AnyObject, commitment: &C) -> bool {
        self.generation == generation
            && self.check == check
            && std::ptr::eq(&raw const *self.item, item)
            && &self.commitment == commitment
    }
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

/// Separate sealed fixture commitment, never a production image or source.
#[cfg(feature = "staging-support")]
#[derive(PartialEq, Eq)]
struct StageCommitment {
    identity: UpdateIdentity,
    source: crate::staging::StageIdentity,
    archive: ArchiveCommitment,
}

#[cfg(feature = "staging-support")]
impl StageCommitment {
    fn offer(&self) -> Offer {
        Offer { target_build: self.identity.target_build, identity: Some(self.identity) }
    }
}

#[cfg(feature = "staging-support")]
fn staging_fresh_offer(item: &AnyObject, builds: (u64, u64)) -> Option<StageCommitment> {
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
    let archive = StageArchiveListing {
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
    identity.valid().then_some(StageCommitment { identity, source, archive })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Available,
    Downloaded,
    Prepared,
    Unknown,
}

impl Stage {
    fn from_raw(stage: isize) -> Self {
        match stage {
            0 => Self::Available,
            1 => Self::Downloaded,
            2 => Self::Prepared,
            _ => Self::Unknown,
        }
    }

    fn can_install(self) -> bool {
        matches!(self, Self::Available | Self::Downloaded)
    }

    fn refusal(self) -> isize {
        if self.can_install() { DISMISS } else { SKIP }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Offer,
    Reserved,
    MayBePrepared,
    FinalAuthorized,
    Installed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cycle<R> {
    generation: u64,
    check: isize,
    phase: Phase,
    token: Option<R>,
}

// Sparkle serializes cycles through one updater's driver. An ambiguous
// successor/terminal must never free an existing held reservation.
#[derive(Debug)]
struct Flow<R> {
    generation: u64,
    active: Option<Cycle<R>>,
    held: Option<R>,
    uncertain: bool,
}

impl<R: Copy> Default for Flow<R> {
    fn default() -> Self {
        Self { generation: 0, active: None, held: None, uncertain: false }
    }
}

impl<R: Copy> Flow<R> {
    fn begin(&mut self, check: isize) -> bool {
        if self.uncertain || self.active.is_some() || !matches!(check, 0..=2) {
            if self.active.is_some() {
                self.uncertain = true;
            }
            return false;
        }
        let Some(generation) = self.generation.checked_add(1) else { return false };
        self.generation = generation;
        self.active = Some(Cycle { generation, check, phase: Phase::Offer, token: None });
        true
    }

    fn current(&self, generation: u64) -> bool {
        !self.uncertain && self.active.is_some_and(|cycle| cycle.generation == generation)
    }

    fn exact_phase_token(&self, generation: u64, phase: Phase, token: R) -> bool
    where
        R: PartialEq,
    {
        self.current(generation) && self.active.is_some_and(|cycle| cycle.phase == phase && cycle.token == Some(token))
    }

    fn can_reserve(&self, generation: u64) -> bool {
        self.current(generation)
            && self.active.is_some_and(|cycle| cycle.phase == Phase::Offer && cycle.token.is_none())
    }

    fn reserve(&mut self, generation: u64, token: R) -> bool {
        if !self.can_reserve(generation) {
            return false;
        }
        if let Some(cycle) = &mut self.active {
            cycle.phase = Phase::Reserved;
            cycle.token = Some(token);
        }
        true
    }

    fn prepared(&mut self) {
        if let Some(cycle) = &mut self.active {
            if matches!(cycle.phase, Phase::Offer | Phase::Reserved) {
                cycle.phase = Phase::MayBePrepared;
            }
            if cycle.token.is_none() {
                self.uncertain = true;
            }
        } else {
            self.uncertain = true;
        }
    }

    fn prepared_token(&self, generation: u64) -> Option<R> {
        if !self.current(generation) {
            return None;
        }
        self.active.filter(|cycle| matches!(cycle.phase, Phase::MayBePrepared | Phase::FinalAuthorized))?.token
    }

    fn can_authorize(&self, generation: u64) -> bool {
        self.current(generation)
            && self.active.is_some_and(|cycle| cycle.phase == Phase::MayBePrepared && cycle.token.is_some())
    }

    fn can_retry_install(&self, generation: u64) -> bool {
        self.current(generation)
            && self.active.is_some_and(|cycle| cycle.phase == Phase::FinalAuthorized && cycle.token.is_some())
    }

    fn authorize(&mut self, generation: u64) -> bool {
        if !self.can_authorize(generation) {
            return false;
        }
        if let Some(cycle) = &mut self.active {
            cycle.phase = Phase::FinalAuthorized;
        }
        true
    }

    fn installed(&mut self) {
        if !self.uncertain
            && let Some(cycle) = &mut self.active
            && cycle.phase == Phase::FinalAuthorized
            && cycle.token.is_some()
        {
            cycle.phase = Phase::Installed;
        }
    }

    // A successful callback in the outgoing product process is not authority
    // to clear its durable marker. The exact incoming staged app verifies it.
    fn hold_installed(&mut self, check: isize) -> bool {
        let matching = self
            .active
            .is_some_and(|cycle| cycle.check == check && cycle.phase == Phase::Installed && cycle.token.is_some());
        if matching {
            self.uncertain = true;
        }
        matching
    }

    fn terminal(&mut self, check: isize) -> Option<R> {
        let cycle = self.active.filter(|cycle| cycle.check == check)?;
        self.active = None;
        if self.uncertain || matches!(cycle.phase, Phase::MayBePrepared | Phase::FinalAuthorized) {
            self.uncertain = true;
            self.held = cycle.token.or(self.held);
            None
        } else {
            cycle.token
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    App(UpdateReservation),
    #[cfg(feature = "test-support")]
    Disposable,
}

pub(super) struct Gate {
    mode: Mode,
    flow: RefCell<Flow<Token>>,
    fresh: RefCell<FreshSelection<FreshOfferProof<ProductionCommitment>>>,
    #[cfg(feature = "staging-support")]
    staging_policy: Option<crate::staging::OfferPolicy>,
    #[cfg(feature = "staging-support")]
    staging_fresh: Option<RefCell<FreshSelection<FreshOfferProof<StageCommitment>>>>,
    #[cfg(feature = "test-support")]
    test_ready: Cell<bool>,
}

impl Gate {
    pub fn new(mode: Mode) -> Rc<Self> {
        #[cfg(feature = "staging-support")]
        let staging_policy = if matches!(mode, Mode::ProductStaging) {
            crate::staging::active_profile().map(|profile| profile.identity().offer_policy)
        } else {
            None
        };
        Rc::new(Self {
            mode,
            flow: RefCell::new(Flow::default()),
            fresh: RefCell::new(FreshSelection::default()),
            #[cfg(feature = "staging-support")]
            staging_policy,
            #[cfg(feature = "staging-support")]
            staging_fresh: (staging_policy == Some(crate::staging::OfferPolicy::FreshArchiveV1))
                .then(|| RefCell::new(FreshSelection::default())),
            #[cfg(feature = "test-support")]
            test_ready: Cell::new(true),
        })
    }

    fn readiness(&self) -> UpdateReadiness {
        match self.mode {
            Mode::Production => app::update_readiness(),
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => app::update_readiness(),
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => {
                if self.test_ready.get() {
                    UpdateReadiness::Ready
                } else {
                    UpdateReadiness::Busy
                }
            }
        }
    }

    pub fn begin(&self, check: isize) -> Result<(), &'static str> {
        #[cfg(feature = "staging-support")]
        if self.product_staging() && self.staging_policy.is_none() {
            return Err(UNAVAILABLE);
        }
        if let Err(reason) = self.ready_for_offer() {
            self.invalidate_fresh();
            return Err(reason);
        }
        if !self.flow.borrow_mut().begin(check) {
            self.invalidate_fresh();
            return Err(UNCERTAIN);
        }
        if self.production() {
            self.fresh.borrow_mut().begin();
        }
        #[cfg(feature = "staging-support")]
        if let Some(slot) = &self.staging_fresh {
            slot.borrow_mut().begin();
        }
        Ok(())
    }

    pub fn ready_for_offer(&self) -> Result<(), &'static str> {
        if self.flow.borrow().uncertain {
            return Err(UNCERTAIN);
        }
        let ready = self.readiness();
        if ready == UpdateReadiness::Ready { Ok(()) } else { Err(ready.message()) }
    }

    pub fn product_staging(&self) -> bool {
        match self.mode {
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => true,
            _ => false,
        }
    }

    fn production(&self) -> bool {
        matches!(self.mode, Mode::Production)
    }

    // Fixed for this Gate from the verified, code-sealed Stage capability.
    // Missing policy cannot fall back to the baseline staging offer.
    fn requires_fresh(&self) -> bool {
        #[cfg(feature = "staging-support")]
        {
            self.production()
                || (self.product_staging() && self.staging_policy != Some(crate::staging::OfferPolicy::Baseline))
        }
        #[cfg(not(feature = "staging-support"))]
        {
            self.production()
        }
    }

    fn invalidate_fresh(&self) {
        if self.production() {
            self.fresh.borrow_mut().invalidate();
        }
        #[cfg(feature = "staging-support")]
        if let Some(slot) = &self.staging_fresh {
            slot.borrow_mut().invalidate();
        }
    }

    fn offer_check(&self, generation: u64) -> Result<isize, &'static str> {
        let flow = self.flow.borrow();
        if !flow.can_reserve(generation) {
            return Err(UNCERTAIN);
        }
        flow.active.map(|cycle| cycle.check).ok_or(UNCERTAIN)
    }

    /// Both real product modes use the App's durable install reservation and
    /// upfront explicit restart consent. Only the minimal disposable host is
    /// permitted to simulate readiness and hold a second final dialog.
    fn product_install(&self) -> bool {
        match self.mode {
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => false,
            _ => true,
        }
    }

    fn offer(&self, item: &AnyObject) -> Result<Offer, &'static str> {
        let Some(builds) = offered_build(item) else {
            #[cfg(feature = "staging-support")]
            if self.product_staging() {
                tracing::warn!(category = "noncanonical-build", "isolated staging offer refused");
            }
            return Err(INVALID_BUILD);
        };
        let identity = match self.mode {
            // The production capability still fails closed at both the
            // controller and App; no fixture identity can authorize this mode.
            Mode::Production => None,
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => Some(staging_offer(item, builds).map_err(|category| {
                // Fixed category only: never emit the received URL, content,
                // version, digest, signing key, profile path or error object.
                tracing::warn!(category, "isolated staging offer refused");
                INVALID_BUILD
            })?),
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => None,
        };
        if self.product_install() && identity.is_none() {
            return Err(UNAVAILABLE);
        }
        Ok(Offer { target_build: builds.1, identity })
    }

    // The pinned 2.11.1 SPUBasicUpdateDriver invokes shouldProceedWithUpdate
    // only for a newly selected item (!resuming). Do not use any other callback
    // or a resumed NotDownloaded state to construct this process-local proof.
    pub fn validate_offer(&self, item: &AnyObject, check: isize) -> Result<(), &'static str> {
        let result = (|| {
            self.ready_for_offer()?;
            if !self.requires_fresh() {
                return if self.product_install() { self.offer(item).map(|_| ()) } else { Ok(()) };
            }
            let generation = self.generation().ok_or(UNCERTAIN)?;
            if self.offer_check(generation)? != check {
                return Err(UNCERTAIN);
            }
            let builds = offered_build(item).ok_or(INVALID_BUILD)?;
            if self.production() {
                let commitment = production_offer(item, builds).ok_or(INVALID_BUILD)?;
                if self.offer_check(generation)? != check {
                    return Err(UNCERTAIN);
                }
                let proof = FreshOfferProof { generation, check, item: item.retain(), commitment };
                return if self.fresh.borrow_mut().select(proof) { Ok(()) } else { Err(UNCERTAIN) };
            }
            #[cfg(feature = "staging-support")]
            {
                let slot = self.staging_fresh.as_ref().ok_or(UNAVAILABLE)?;
                let commitment = staging_fresh_offer(item, builds).ok_or(INVALID_BUILD)?;
                if self.offer_check(generation)? != check {
                    return Err(UNCERTAIN);
                }
                let proof = FreshOfferProof { generation, check, item: item.retain(), commitment };
                if !slot.borrow_mut().select(proof) {
                    return Err(UNCERTAIN);
                }
                tracing::info!("isolated fresh staging offer selected");
                Ok(())
            }
            #[cfg(not(feature = "staging-support"))]
            Err(UNAVAILABLE)
        })();
        if result.is_err() {
            self.invalidate_fresh();
        }
        result
    }

    fn display_offer(&self, generation: u64, item: &AnyObject) -> Result<Offer, &'static str> {
        if !self.requires_fresh() {
            return self.offer(item);
        }
        let result = (|| {
            self.ready_for_offer()?;
            let check = self.offer_check(generation)?;
            let builds = offered_build(item).ok_or(INVALID_BUILD)?;
            if self.production() {
                let commitment = production_offer(item, builds).ok_or(INVALID_BUILD)?;
                if self.offer_check(generation)? != check
                    || !self.fresh.borrow_mut().display(|proof| proof.matches(generation, check, item, &commitment))
                {
                    return Err(UNCERTAIN);
                }
                return Ok(commitment.offer());
            }
            #[cfg(feature = "staging-support")]
            {
                let slot = self.staging_fresh.as_ref().ok_or(UNAVAILABLE)?;
                let commitment = staging_fresh_offer(item, builds).ok_or(INVALID_BUILD)?;
                if self.offer_check(generation)? != check
                    || !slot.borrow_mut().display(|proof| proof.matches(generation, check, item, &commitment))
                {
                    return Err(UNCERTAIN);
                }
                tracing::info!("isolated fresh staging offer displayed");
                Ok(commitment.offer())
            }
            #[cfg(not(feature = "staging-support"))]
            Err(UNAVAILABLE)
        })();
        if result.is_err() {
            self.invalidate_fresh();
        }
        result
    }

    fn confirm_initial(&self, generation: u64, offer: Offer) -> bool {
        if !self.product_install() {
            return true;
        }
        let Some(mtm) = MainThreadMarker::new() else { return false };
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&trf(CONFIRM_TITLE, &[text(offer.target_build.to_string())])));
        alert.setInformativeText(&NSString::from_str(&tr(CONFIRM_NOTE)));
        alert.addButtonWithTitle(&NSString::from_str(&tr(CONFIRM_INSTALL)));
        let cancel = alert.addButtonWithTitle(&NSString::from_str(&tr("Cancel")));
        cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        alert.runModal() == NSAlertFirstButtonReturn && self.flow.borrow().can_reserve(generation)
    }

    fn generation(&self) -> Option<u64> {
        self.flow.borrow().active.map(|cycle| cycle.generation)
    }

    fn reserve(&self, generation: u64, offer: Offer, selected_item: Option<&AnyObject>) -> Result<(), &'static str> {
        if !self.flow.borrow().can_reserve(generation) {
            return Err(UNCERTAIN);
        }
        self.ready_for_offer()?;
        if !self.profile_valid() {
            return Err(UNAVAILABLE);
        }
        let token = match self.mode {
            Mode::Production => {
                // AppKit's confirmation modal can reenter the event loop.
                // Re-read the same selected public item and local image after
                // returning; never depend on the earlier borrowed object.
                let item = selected_item.ok_or(UNCERTAIN)?;
                let check = self.offer_check(generation)?;
                let builds = offered_build(item).ok_or(INVALID_BUILD)?;
                let commitment = production_offer(item, builds).ok_or(INVALID_BUILD)?;
                if commitment.offer() != offer
                    || self.offer_check(generation)? != check
                    || !self.fresh.borrow_mut().consume(|proof| proof.matches(generation, check, item, &commitment))
                {
                    return Err(UNCERTAIN);
                }
                // Consumption alone is not authorization. The existing App
                // reservation rechecks readiness and writes the durable marker
                // before the caller can forward the first Install reply.
                Token::App(app::reserve_update(offer.identity.ok_or(INVALID_BUILD)?).map_err(UpdateReadiness::message)?)
            }
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => {
                if self.requires_fresh() {
                    let slot = self.staging_fresh.as_ref().ok_or(UNAVAILABLE)?;
                    let item = selected_item.ok_or(UNCERTAIN)?;
                    let check = self.offer_check(generation)?;
                    let builds = offered_build(item).ok_or(INVALID_BUILD)?;
                    let commitment = staging_fresh_offer(item, builds).ok_or(INVALID_BUILD)?;
                    if commitment.offer() != offer
                        || self.offer_check(generation)? != check
                        || !slot.borrow_mut().consume(|proof| proof.matches(generation, check, item, &commitment))
                    {
                        return Err(UNCERTAIN);
                    }
                    tracing::info!("isolated fresh staging offer consumed");
                }
                Token::App(app::reserve_update(offer.identity.ok_or(INVALID_BUILD)?).map_err(UpdateReadiness::message)?)
            }
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => Token::Disposable,
        };
        if self.flow.borrow_mut().reserve(generation, token) {
            #[cfg(feature = "staging-support")]
            if self.staging_fresh.is_some() {
                tracing::info!("isolated fresh staging reservation established");
            }
            Ok(())
        } else {
            // Install was never sent to Sparkle with this newly acquired token.
            self.release(token);
            Err(UNCERTAIN)
        }
    }

    fn profile_valid(&self) -> bool {
        match self.mode {
            Mode::Production => app::production_update_source().is_some(),
            #[cfg(feature = "staging-support")]
            Mode::ProductStaging => crate::staging::active_profile().is_some_and(|profile| {
                Some(profile.identity().offer_policy) == self.staging_policy && profile.verify_current().is_ok()
            }),
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => true,
        }
    }

    fn final_ready(&self, generation: u64, retry: bool) -> bool {
        if !self.profile_valid() {
            return false;
        }
        let token = self.flow.borrow().prepared_token(generation);
        match token {
            Some(Token::App(token)) => app::update_reservation_ready(token, retry),
            #[cfg(feature = "test-support")]
            Some(Token::Disposable) => self.test_ready.get(),
            None => false,
        }
    }

    fn matching_production_token(&self, generation: u64, token: UpdateReservation) -> bool {
        matches!(self.mode, Mode::Production)
            && self.flow.borrow().active.is_some_and(|cycle| {
                cycle.generation == generation && matches!(cycle.token, Some(Token::App(current)) if current == token)
            })
    }

    fn refuse_matching_production(&self, generation: u64, token: Option<Token>) {
        let Some(Token::App(reservation)) = token else { return };
        if !matches!(self.mode, Mode::Production) || !self.matching_production_token(generation, reservation) {
            return;
        }
        // Do not hold a RefCell borrow while calling App. A reentrant change
        // must never cause a refusal write to another cycle's reservation.
        app::refuse_update_final(reservation);
        if self.matching_production_token(generation, reservation) {
            self.flow.borrow_mut().uncertain = true;
        }
    }

    fn initial_reply_ready(&self, generation: u64) -> bool {
        let token = self
            .flow
            .borrow()
            .active
            .filter(|cycle| cycle.generation == generation && cycle.phase == Phase::Reserved)
            .and_then(|cycle| cycle.token);
        let current =
            token.is_some_and(|token| self.flow.borrow().exact_phase_token(generation, Phase::Reserved, token));
        let ready = current
            && matches!(token, Some(Token::App(reservation)) if app::update_reservation_ready(reservation, false));
        let ready = ready
            && token.is_some_and(|token| self.flow.borrow().exact_phase_token(generation, Phase::Reserved, token));
        if !ready {
            self.refuse_matching_production(generation, token);
        }
        ready
    }

    fn retry_install_ready(&self, generation: u64) -> bool {
        // Retry termination only after the explicit final Install authorization.
        // Production additionally requires the exact durable observed phase.
        let token = self.flow.borrow().prepared_token(generation);
        let authorized = self.flow.borrow().can_retry_install(generation);
        let ready = authorized && self.final_ready(generation, true);
        let ready = ready
            && token
                .is_some_and(|token| self.flow.borrow().exact_phase_token(generation, Phase::FinalAuthorized, token));
        if authorized && !ready {
            self.refuse_matching_production(generation, token);
        }
        ready
    }

    fn authorize_final(&self, generation: u64) -> bool {
        let token = self.flow.borrow().prepared_token(generation);
        let can_authorize = self.flow.borrow().can_authorize(generation);
        if !can_authorize || !self.final_ready(generation, false) {
            self.refuse_matching_production(generation, token);
            return false;
        }
        let allowed = match token {
            Some(Token::App(token)) => app::authorize_update_final(token),
            #[cfg(feature = "test-support")]
            Some(Token::Disposable) => self.test_ready.get(),
            None => false,
        };
        let same_token_and_phase = allowed
            && token.is_some_and(|token| self.flow.borrow().exact_phase_token(generation, Phase::MayBePrepared, token));
        let authorized = same_token_and_phase && self.flow.borrow_mut().authorize(generation);
        if !authorized {
            self.refuse_matching_production(generation, token);
        }
        authorized
    }

    fn release(&self, token: Token) {
        let released = match token {
            Token::App(token) => app::release_update(token),
            #[cfg(feature = "test-support")]
            Token::Disposable => true,
        };
        if !released {
            let mut flow = self.flow.borrow_mut();
            flow.held = Some(token);
            flow.uncertain = true;
            warning(UNCERTAIN);
        }
    }

    fn cancel_prepared(&self) {
        self.invalidate_fresh();
        let mut flow = self.flow.borrow_mut();
        flow.prepared();
        flow.uncertain = true;
    }

    pub fn terminal(&self, check: isize) {
        self.invalidate_fresh();
        let (token, became_uncertain) = {
            let mut flow = self.flow.borrow_mut();
            let was_uncertain = flow.uncertain;
            let relaunch_pending = self.product_install() && flow.hold_installed(check);
            let token = flow.terminal(check);
            // Successful old-process completion is not an update cancellation
            // failure. Keep the token for the verified target startup instead.
            (token, !was_uncertain && flow.uncertain && !relaunch_pending)
        };
        if let Some(token) = token {
            self.release(token);
        }
        if became_uncertain {
            warning(UNCERTAIN);
        }
    }

    pub fn checkable(&self) -> bool {
        !self.flow.borrow().uncertain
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

fn warning(reason: &'static str) {
    dispatch2::DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&tr(BLOCKED_TITLE)));
        alert.setInformativeText(&NSString::from_str(&tr(reason)));
        alert.addButtonWithTitle(&NSString::from_str(&tr("OK")));
        let _ = alert.runModal();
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
            self.ivars().gate.invalidate_fresh();
            unsafe {
                let () = msg_send![&*self.ivars().standard, showUpdateNotFoundWithError: error, acknowledgement: acknowledgement];
            }
        }
        #[unsafe(method(showUpdaterError:acknowledgement:))]
        fn error(&self, error: &NSError, acknowledgement: &DynBlock<dyn Fn()>) {
            self.ivars().gate.invalidate_fresh();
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
            self.ivars().gate.invalidate_fresh();
            self.ivars().gate.flow.borrow_mut().prepared();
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
            let gate = self.ivars().gate.clone();
            let generation = gate.generation();
            let retry = retry.copy();
            let guarded = RcBlock::new(move || {
                if !terminated && generation.is_some_and(|generation| gate.retry_install_ready(generation)) {
                    retry.call(());
                } else if !terminated {
                    warning(UNCERTAIN);
                }
            });
            unsafe {
                let () = msg_send![&*self.ivars().standard, showInstallingUpdateWithApplicationTerminated: terminated, retryTerminatingApplication: &*guarded];
            }
        }
        #[unsafe(method(showUpdateInstalledAndRelaunched:acknowledgement:))]
        fn installed(&self, relaunched: bool, acknowledgement: &DynBlock<dyn Fn()>) {
            self.ivars().gate.flow.borrow_mut().installed();
            unsafe {
                let () = msg_send![&*self.ivars().standard, showUpdateInstalledAndRelaunched: relaunched, acknowledgement: acknowledgement];
            }
        }
        #[unsafe(method(dismissUpdateInstallation))]
        fn dismiss(&self) {
            // Native window teardown is not a terminal acknowledgement.
            // Retire only the nonauthorizing selection, never an App token.
            self.ivars().gate.invalidate_fresh();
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
        let nil: Option<&AnyObject> = None;
        let standard: Option<Retained<AnyObject>> =
            unsafe { msg_send![allocated, initWithHostBundle: &*NSBundle::mainBundle(), delegate: nil] };
        let this = Self::alloc(mtm).set_ivars(DriverIvars { standard: standard.ok_or(UNAVAILABLE)?, gate });
        Ok(unsafe { msg_send![super(this), init] })
    }

    fn show_offer(&self, item: &AnyObject, user_state: &AnyObject, reply: &DynBlock<dyn Fn(isize)>) {
        let stage = Stage::from_raw(unsafe { msg_send![user_state, stage] });
        let gate = self.ivars().gate.clone();
        if !stage.can_install() {
            // A resumed prepared installer is not a new update offer. Never
            // Dismiss it: the helper could otherwise install after quitting.
            gate.cancel_prepared();
            reply.call((stage.refusal(),));
            warning(UNCERTAIN);
            return;
        }
        // A downloaded/resumed freshness-guarded offer is never a first install.
        // Skip requests cancellation, not proof of terminal acknowledgement.
        if gate.requires_fresh() && stage != Stage::Available {
            gate.invalidate_fresh();
            reply.call((SKIP,));
            warning(INVALID_BUILD);
            return;
        }
        let Some(generation) = gate.generation() else {
            gate.invalidate_fresh();
            reply.call((if gate.requires_fresh() { SKIP } else { DISMISS },));
            return;
        };
        let information_only: bool = unsafe { msg_send![item, isInformationOnlyUpdate] };
        let offer = gate.display_offer(generation, item);
        if gate.product_install()
            && let Err(reason) = offer
        {
            reply.call((if gate.requires_fresh() { SKIP } else { DISMISS },));
            warning(reason);
            return;
        }
        let selected_item = gate.requires_fresh().then(|| item.retain());
        let reply = reply.copy();
        let consumed = Cell::new(false);
        let guarded = RcBlock::new(move |choice: isize| {
            if consumed.replace(true) || !gate.flow.borrow().current(generation) {
                return;
            }
            let choice = match choice {
                INSTALL if !information_only => {
                    match offer.and_then(|offer| {
                        if !gate.confirm_initial(generation, offer) {
                            return Ok(DISMISS);
                        }
                        gate.reserve(generation, offer, selected_item.as_deref()).map(|()| INSTALL)
                    }) {
                        Ok(choice) => choice,
                        Err(reason) => {
                            warning(reason);
                            DISMISS
                        }
                    }
                }
                SKIP => SKIP,
                _ => DISMISS,
            };
            // A reentrant modal may have finished the earlier check. Never
            // poison a new cycle or answer the stale native reply block.
            if gate.requires_fresh() {
                if !gate.flow.borrow().current(generation) {
                    return;
                }
                if choice != INSTALL {
                    gate.invalidate_fresh();
                }
            }
            if choice == INSTALL && matches!(gate.mode, Mode::Production) && !gate.initial_reply_ready(generation) {
                if gate.generation() == Some(generation) {
                    gate.invalidate_fresh();
                    reply.call((SKIP,));
                    warning(UNCERTAIN);
                }
                return;
            }
            reply.call((choice,));
        });
        unsafe {
            let () = msg_send![&*self.ivars().standard, showUpdateFoundWithAppcastItem: item, state: user_state, reply: &*guarded];
        }
    }

    fn show_final(&self, reply: &DynBlock<dyn Fn(isize)>) {
        let gate = &self.ivars().gate;
        gate.flow.borrow_mut().prepared();
        let generation = gate.generation();
        if gate.product_install() {
            // The exact initial Install & Restart Now was explicit consent.
            // No Later or prepared waiting window: durably authorize final now,
            // or request Skip and retain the unresolved marker.
            if generation.is_some_and(|generation| gate.authorize_final(generation)) {
                reply.call((INSTALL,));
            } else {
                gate.cancel_prepared();
                reply.call((SKIP,));
                warning(UNCERTAIN);
            }
            return;
        }
        if generation.is_none_or(|generation| !gate.final_ready(generation, false)) {
            gate.cancel_prepared();
            reply.call((SKIP,));
            warning(UNCERTAIN);
            return;
        }
        // The standard 2.11.1 final status window only provides Install and
        // Relaunch. Use a native two-choice alert, without a dangerous Later.
        let () = unsafe { msg_send![&*self.ivars().standard, dismissUpdateInstallation] };
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(&NSString::from_str(&tr(READY_TITLE)));
        alert.setInformativeText(&NSString::from_str(&tr(READY_NOTE)));
        alert.addButtonWithTitle(&NSString::from_str(&tr(INSTALL_TITLE)));
        let cancel = alert.addButtonWithTitle(&NSString::from_str(&tr(CANCEL_TITLE)));
        cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        let response = alert.runModal();
        let Some(generation) = generation else { return };
        if !gate.flow.borrow().current(generation) {
            return;
        }
        if response == NSAlertFirstButtonReturn && gate.authorize_final(generation) {
            reply.call((INSTALL,));
        } else {
            // Skip requests cancellation; it does not prove that the external
            // helper acknowledged it. The matching token remains held.
            gate.cancel_prepared();
            reply.call((SKIP,));
            warning(UNCERTAIN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "staging-support")]
    #[test]
    fn missing_sealed_staging_profile_never_falls_back_to_baseline_offer() {
        assert!(crate::staging::active_profile().is_none());
        let gate = Gate::new(Mode::ProductStaging);
        assert!(gate.requires_fresh());
        assert!(gate.staging_fresh.is_none());
        assert_eq!(gate.begin(0), Err(UNAVAILABLE));
        assert!(gate.generation().is_none());
    }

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

    #[test]
    fn outgoing_product_success_does_not_release_the_final_reservation() {
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        assert!(flow.reserve(flow.generation, 1));
        flow.prepared();
        assert!(flow.authorize(flow.generation));
        flow.installed();
        assert!(!flow.hold_installed(1));
        assert!(flow.hold_installed(0));
        assert_eq!(flow.terminal(0), None);
        assert_eq!(flow.held, Some(1));
        assert!(!flow.begin(0));
    }

    #[test]
    fn termination_retry_requires_current_final_authorization() {
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        let generation = flow.generation;
        assert!(!flow.can_retry_install(generation));
        assert!(flow.reserve(generation, 1));
        assert!(!flow.can_retry_install(generation));
        flow.prepared();
        assert!(!flow.can_retry_install(generation));
        assert!(flow.authorize(generation));
        assert!(flow.can_retry_install(generation));
        assert!(!flow.can_retry_install(generation + 1));
        flow.uncertain = true;
        assert!(!flow.can_retry_install(generation));
        assert_eq!(flow.terminal(0), None);
        assert!(!flow.can_retry_install(generation));
    }

    #[test]
    fn public_stage_refusal_never_defers_a_prepared_or_unknown_installer() {
        for (stage, choice) in [(0, DISMISS), (1, DISMISS), (2, SKIP), (-1, SKIP), (3, SKIP)] {
            assert_eq!(Stage::from_raw(stage).refusal(), choice);
        }
    }

    #[test]
    fn only_a_matching_nonprepared_terminal_releases_and_old_callbacks_cannot_reserve() {
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        let generation = flow.generation;
        assert!(flow.reserve(generation, 1));
        assert!(!flow.reserve(generation, 2));
        assert_eq!(flow.terminal(1), None);
        assert_eq!(flow.terminal(0), Some(1));
        assert!(flow.begin(0));
        assert!(!flow.reserve(generation, 3));
        assert!(flow.reserve(flow.generation, 4));
        assert_eq!(flow.terminal(0), Some(4));
        assert_eq!(flow.terminal(0), None);
    }

    #[test]
    fn exact_phase_and_token_are_required_after_a_same_generation_state_change() {
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        let generation = flow.generation;
        assert!(flow.reserve(generation, 9));
        assert!(flow.exact_phase_token(generation, Phase::Reserved, 9));
        assert!(!flow.exact_phase_token(generation, Phase::Reserved, 8));
        assert!(!flow.exact_phase_token(generation + 1, Phase::Reserved, 9));
        flow.prepared();
        assert!(flow.current(generation));
        assert!(!flow.exact_phase_token(generation, Phase::Reserved, 9));
        assert!(flow.exact_phase_token(generation, Phase::MayBePrepared, 9));
        assert!(flow.authorize(generation));
        assert!(flow.exact_phase_token(generation, Phase::FinalAuthorized, 9));
        flow.installed();
        assert!(flow.current(generation));
        assert!(!flow.exact_phase_token(generation, Phase::FinalAuthorized, 9));
        assert!(flow.exact_phase_token(generation, Phase::Installed, 9));
        flow.uncertain = true;
        assert!(!flow.exact_phase_token(generation, Phase::Installed, 9));
    }

    #[test]
    fn prepared_cancel_or_unknown_cycle_keeps_the_reservation_but_confirmed_install_can_release() {
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        assert!(flow.reserve(flow.generation, 1));
        flow.prepared();
        assert_eq!(flow.prepared_token(flow.generation), Some(1));
        assert_eq!(flow.terminal(0), None);
        assert_eq!(flow.held, Some(1));
        assert!(flow.uncertain);
        assert!(!flow.begin(0));
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        flow.prepared();
        assert!(flow.uncertain);
        assert!(!flow.reserve(flow.generation, 2));
        let mut flow = Flow::default();
        assert!(flow.begin(0));
        assert!(flow.reserve(flow.generation, 3));
        flow.prepared();
        assert!(flow.authorize(flow.generation));
        assert!(!flow.authorize(flow.generation));
        flow.installed();
        assert_eq!(flow.terminal(0), Some(3));
    }
}

#[cfg(test)]
#[path = "driver_stress.rs"]
mod driver_stress;

#[cfg(test)]
#[path = "production_driver_stress.rs"]
mod production_driver_stress;
