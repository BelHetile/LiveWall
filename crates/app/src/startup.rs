use std::io::IsTerminal;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use livewall::{
    App, BindOutcome, ControlLock, Event, Notice, Paths, Refusal, Strings, Words, cleanup, install, ordinary_start,
    post, prepare, proto, select_language, serve, ui, updater, with,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply,
};
use objc2_foundation::{NSArray, NSLocale, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;

static SOCKET_PATH: OnceLock<PathBuf> = OnceLock::new();
static NOTICES: OnceLock<Vec<Notice>> = OnceLock::new();

// This source is compiled into both distinct binaries. Each entry constructs
// only its own variant; neither can silently fall back to the other.
#[allow(dead_code, reason = "shared by the separate product and staging entry points")]
pub(super) enum Mode {
    Product,
    #[cfg(feature = "staging-support")]
    Staging(Arc<livewall::staging::VerifiedProfile>),
}

impl Mode {
    fn isolated(&self) -> bool {
        match self {
            Self::Product => false,
            #[cfg(feature = "staging-support")]
            Self::Staging(_) => true,
        }
    }

    fn paths(&self) -> std::io::Result<(Paths, PathBuf)> {
        match self {
            Self::Product => {
                // The staging capability must never enter production startup.
                if livewall::staging_active() {
                    return Err(std::io::Error::other("staging capability cannot enter production startup"));
                }
                Ok((Paths::detect().follow_link()?, proto::socket_path()))
            }
            #[cfg(feature = "staging-support")]
            Self::Staging(profile) => {
                let active = livewall::staging::active_profile()
                    .ok_or_else(|| std::io::Error::other("staging capability is inactive"))?;
                if !Arc::ptr_eq(active, profile) {
                    return Err(std::io::Error::other("different staging capability"));
                }
                profile.verify_current()?;
                Ok((Paths::for_staging(profile)?, profile.socket()))
            }
        }
    }

    #[cfg_attr(
        not(feature = "staging-support"),
        allow(clippy::unnecessary_wraps, reason = "shared startup guard is fallible in isolated staging")
    )]
    fn verify(&self) -> std::io::Result<()> {
        match self {
            Self::Product => Ok(()),
            #[cfg(feature = "staging-support")]
            Self::Staging(profile) => profile.verify_paths(),
        }
    }

    fn bootstrap(&self, control: &ControlLock, paths: &Paths) -> std::io::Result<livewall::Startup> {
        match self {
            Self::Product => control.bootstrap(paths),
            #[cfg(feature = "staging-support")]
            Self::Staging(profile) => control.bootstrap_staging(paths, profile),
        }
    }

    #[cfg_attr(
        not(feature = "staging-support"),
        allow(clippy::unnecessary_wraps, reason = "shared startup constructor is fallible in isolated staging")
    )]
    fn app(
        &self,
        startup: livewall::Startup,
        control: Arc<ControlLock>,
        mtm: MainThreadMarker,
    ) -> std::io::Result<(App, Vec<livewall::Warning>)> {
        match self {
            Self::Product => Ok(App::from_startup(startup, control, mtm)),
            #[cfg(feature = "staging-support")]
            Self::Staging(profile) => App::from_staging(startup, control, mtm, Arc::clone(profile)),
        }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = bool]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            livewall::settle_update(self.mtm());
            ui::launched();
            if let Some(notices) = NOTICES.get().filter(|_| may_ask(*self.ivars())) {
                notices.iter().for_each(ui::tell);
            }
        }

        #[unsafe(method(applicationDidBecomeActive:))]
        fn did_become_active(&self, _notification: &NSNotification) {
            ui::became_active();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _application: &NSApplication, _visible: bool) -> bool {
            ui::reopen();
            true
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            if !*self.ivars() {
                ui::open_urls(&urls.to_vec());
            }
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _application: &NSApplication) -> NSApplicationTerminateReply {
            // A refusal, even for a second, would call off the restart or the shutdown of the whole Mac.
            updater::stopping(self.mtm());
            let _ = with(App::wind_down);
            NSApplicationTerminateReply::TerminateNow
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            updater::stopping(self.mtm());
            let _ = with(App::wind_down);
            if let Some(path) = SOCKET_PATH.get() {
                cleanup(path);
            }
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, isolated: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(isolated);
        return unsafe { msg_send![super(this), init] };
    }
}

/// Why the start failed, and whether another try in this process makes sense.
struct Failure {
    refusal: Refusal,
    again: bool,
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        Self { refusal, again: true }
    }
}

fn unable(error: impl std::fmt::Display) -> Failure {
    Refusal::Start(error.to_string()).into()
}

pub(super) fn run(mode: &Mode) -> ExitCode {
    init_logging(mode.isolated());
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::error!("must run on the main thread");
        return ExitCode::FAILURE;
    };
    loop {
        // By now the folder and the socket are free again: `lwctl` must not wait for an answer to the alert.
        let failure = match start(mode, mtm) {
            Ok(code) => return code,
            Err(failure) => failure,
        };
        tracing::error!(error = %failure.refusal, "LiveWall did not start");
        if !may_ask(mode.isolated()) || !ask_again(mtm, &failure) {
            return ExitCode::FAILURE;
        }
    }
}

/// Tests and starts with a folder of their own only write to the log.
fn may_ask(isolated: bool) -> bool {
    !isolated && !cfg!(any(test, feature = "test-support")) && ordinary_start()
}

#[allow(
    clippy::too_many_lines,
    reason = "keep the ordered startup checks, socket ownership, App installation and runtime shutdown visibly in one path"
)]
fn start(mode: &Mode, mtm: MainThreadMarker) -> Result<ExitCode, Failure> {
    let (paths, socket_path) = mode.paths().map_err(|error| Refusal::storage(Paths::detect().control_dir(), error))?;
    let refused = |error| Failure::from(Refusal::storage(paths.control_dir(), error));
    let control = match ControlLock::acquire(paths.control_dir()) {
        Ok(lock) => Arc::new(lock),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            if running_socket(&socket_path) {
                println!("already running");
                return Ok(ExitCode::SUCCESS);
            }
            return Err(Refusal::InUse.into());
        }
        Err(error) => return Err(refused(error)),
    };
    mode.verify().map_err(refused)?;
    let _ = SOCKET_PATH.set(socket_path.clone());

    let listener = match prepare(&socket_path) {
        Ok(BindOutcome::Bound(listener)) => listener,
        Ok(BindOutcome::AlreadyRunning) => {
            println!("already running");
            return Ok(ExitCode::SUCCESS);
        }
        Err(error) => return Err(unable(format!("{}: {error}", socket_path.display()))),
    };
    let _socket_guard = SocketGuard(socket_path.clone());
    let mut startup = mode.bootstrap(&control, &paths).map_err(refused)?;
    mode.verify().map_err(refused)?;
    let mut notices: Vec<_> = startup.notice.take().into_iter().collect();
    let paths = &startup.paths;
    // Production preserves existing cleanup. Staging refuses unsupported
    // journals/scratch during its own guarded bootstrap, never broadly purges.
    if !mode.isolated() {
        if let Err(error) = paths.reset_incoming() {
            tracing::warn!(%error, "cannot reset the incoming directory");
        }
        paths.discard_unfinished();
    }

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(unable)?;

    let adopted = {
        let _guard = runtime.enter();
        tokio::net::UnixListener::from_std(listener)
    };
    let listener = adopted.map_err(unable)?;

    {
        let _guard = runtime.enter();
        // The menu bar item is created with the App. Without an application object
        // AppKit stops the process on macOS 15 when nothing else has made one before.
        let _ = NSApplication::sharedApplication(mtm);
        let (app, warnings) = mode.app(startup, Arc::clone(&control), mtm).map_err(unable)?;
        install(app);
        for warning in warnings {
            tracing::warn!(%warning, "store");
            notices.extend(warning.backup.map(|copy| Notice::SettingsLost { copy }));
        }
        let _ = NOTICES.set(notices);

        runtime.spawn(serve(listener));
        runtime.spawn(watch_signals());

        ui::show_in_dock(mtm, false);
        ui::install(mtm).map_err(|error| Failure { again: false, ..unable(error) })?;
        let application = NSApplication::sharedApplication(mtm);
        let delegate = Delegate::new(mtm, mode.isolated());
        application.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        application.run();
    }

    cleanup(&socket_path);
    runtime.shutdown_timeout(Duration::from_secs(2));
    return Ok(ExitCode::SUCCESS);
}

// The settings may be what cannot be read, so the language is the one of the system.
fn ask_again(mtm: MainThreadMarker, failure: &Failure) -> bool {
    let preferred: Vec<_> = NSLocale::preferredLanguages().to_vec().iter().map(ToString::to_string).collect();
    let strings = Strings::new(select_language(None, &preferred));
    let Words { title, text } = failure.refusal.words(&strings);
    let application = NSApplication::sharedApplication(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(&title));
    alert.setInformativeText(&NSString::from_str(&text));
    if failure.again {
        alert.addButtonWithTitle(&NSString::from_str(&strings.get("Try Again")));
    }
    alert.addButtonWithTitle(&NSString::from_str(&strings.get("Quit LiveWall")));
    ui::show_in_dock(mtm, true);
    #[allow(deprecated, reason = "the way the rest of the app comes to the front")]
    application.activateIgnoringOtherApps(true);
    let answer = alert.runModal();
    failure.again && answer == NSAlertFirstButtonReturn
}
// Preserve the existing second launch behavior without ever binding/unlinking
// a socket when another process owns the control root.
fn running_socket(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
        && std::os::unix::net::UnixStream::connect(path).is_ok()
}

struct SocketGuard(PathBuf);
impl Drop for SocketGuard {
    fn drop(&mut self) {
        cleanup(&self.0);
    }
}

async fn watch_signals() {
    let Ok(mut terminate) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) else {
        return;
    };
    let Ok(mut interrupt) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()) else {
        return;
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    post(Event::Quit);
}

fn init_logging(isolated: bool) {
    let subsystem = if isolated { "io.github.belhetile.livewall.qa.updater" } else { "io.github.belhetile.livewall" };
    let oslog = tracing_oslog::OsLogger::new(subsystem, "engine");
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_filter(tracing_subscriber::filter::LevelFilter::WARN);
    let subscriber = tracing_subscriber::registry().with(oslog).with(stderr);
    let _ = tracing::subscriber::set_global_default(subscriber);
}
