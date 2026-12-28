//! Public Sparkle 2.11.1 user-driver adapter. Install consent and installer
//! lifecycle are distinct from an update check or a dismissed native window.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, extern_protocol, msg_send, sel};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn};
use objc2_foundation::{NSBundle, NSDictionary, NSError, NSLocalizedDescriptionKey, NSString};

use super::{Mode, UNAVAILABLE};
use crate::app::{self, UpdateReadiness, UpdateReservation};
use crate::i18n::tr;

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
            cycle.phase = Phase::MayBePrepared;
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
        self.active.filter(|cycle| cycle.phase == Phase::MayBePrepared)?.token
    }

    fn installed(&mut self) {
        if !self.uncertain
            && let Some(cycle) = &mut self.active
            && cycle.phase == Phase::MayBePrepared
            && cycle.token.is_some()
        {
            cycle.phase = Phase::Installed;
        }
    }

    fn terminal(&mut self, check: isize) -> Option<R> {
        let cycle = self.active.filter(|cycle| cycle.check == check)?;
        self.active = None;
        if self.uncertain || cycle.phase == Phase::MayBePrepared {
            self.uncertain = true;
            self.held = cycle.token.or(self.held);
            None
        } else {
            cycle.token
        }
    }
}

#[derive(Clone, Copy)]
enum Token {
    App(UpdateReservation),
    #[cfg(feature = "test-support")]
    Disposable,
}

pub(super) struct Gate {
    mode: Mode,
    flow: RefCell<Flow<Token>>,
    #[cfg(feature = "test-support")]
    test_ready: Cell<bool>,
}

impl Gate {
    pub fn new(mode: Mode) -> Rc<Self> {
        Rc::new(Self {
            mode,
            flow: RefCell::new(Flow::default()),
            #[cfg(feature = "test-support")]
            test_ready: Cell::new(true),
        })
    }

    fn readiness(&self) -> UpdateReadiness {
        match self.mode {
            Mode::Production => app::update_readiness(),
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
        self.ready_for_offer()?;
        if self.flow.borrow_mut().begin(check) { Ok(()) } else { Err(UNCERTAIN) }
    }

    pub fn ready_for_offer(&self) -> Result<(), &'static str> {
        if self.flow.borrow().uncertain {
            return Err(UNCERTAIN);
        }
        let ready = self.readiness();
        if ready == UpdateReadiness::Ready { Ok(()) } else { Err(ready.message()) }
    }

    fn generation(&self) -> Option<u64> {
        self.flow.borrow().active.map(|cycle| cycle.generation)
    }

    fn reserve(&self, generation: u64, builds: (u64, u64)) -> Result<(), &'static str> {
        if !self.flow.borrow().can_reserve(generation) {
            return Err(UNCERTAIN);
        }
        self.ready_for_offer()?;
        let token = match self.mode {
            Mode::Production => Token::App(app::reserve_update(builds.0, builds.1).map_err(UpdateReadiness::message)?),
            #[cfg(feature = "test-support")]
            Mode::DisposableTest => Token::Disposable,
        };
        if self.flow.borrow_mut().reserve(generation, token) {
            Ok(())
        } else {
            // Install was never sent to Sparkle with this newly acquired token.
            self.release(token);
            Err(UNCERTAIN)
        }
    }

    fn final_ready(&self, generation: u64) -> bool {
        let token = self.flow.borrow().prepared_token(generation);
        match token {
            Some(Token::App(token)) => app::update_reservation_ready(token),
            #[cfg(feature = "test-support")]
            Some(Token::Disposable) => self.test_ready.get(),
            None => false,
        }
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
        let mut flow = self.flow.borrow_mut();
        flow.prepared();
        flow.uncertain = true;
    }

    pub fn terminal(&self, check: isize) {
        let (token, became_uncertain) = {
            let mut flow = self.flow.borrow_mut();
            let was_uncertain = flow.uncertain;
            let token = flow.terminal(check);
            (token, !was_uncertain && flow.uncertain)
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
                if !terminated && generation.is_some_and(|generation| gate.final_ready(generation)) {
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
        let Some(generation) = gate.generation() else {
            reply.call((DISMISS,));
            return;
        };
        let information_only: bool = unsafe { msg_send![item, isInformationOnlyUpdate] };
        let builds = offered_build(item);
        let reply = reply.copy();
        let consumed = Cell::new(false);
        let guarded = RcBlock::new(move |choice: isize| {
            if consumed.replace(true) || !gate.flow.borrow().current(generation) {
                return;
            }
            let choice = match choice {
                INSTALL if !information_only => {
                    match builds.ok_or(INVALID_BUILD).and_then(|builds| gate.reserve(generation, builds)) {
                        Ok(()) => INSTALL,
                        Err(reason) => {
                            warning(reason);
                            DISMISS
                        }
                    }
                }
                SKIP => SKIP,
                _ => DISMISS,
            };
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
        if generation.is_none_or(|generation| !gate.final_ready(generation)) {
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
        if response == NSAlertFirstButtonReturn && gate.final_ready(generation) {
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
        flow.installed();
        assert_eq!(flow.terminal(0), Some(3));
    }
}
