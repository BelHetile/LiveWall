use std::io::IsTerminal;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use livewall::{
    App, BindOutcome, ControlLock, Event, LegacyRecoveryRequired, Paths, Strings, cleanup, install, post, prepare,
    proto, select_language, serve, ui, updater, with,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAlert, NSAlertStyle, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply};
use objc2_foundation::{NSArray, NSLocale, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;

static SOCKET_PATH: OnceLock<PathBuf> = OnceLock::new();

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
                Ok((Paths::detect(), proto::socket_path()))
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
            #[cfg(feature = "staging-support")]
            if *self.ivars() {
                // A target relaunch must prove the exact durable installation
                // before enabling the staging updater again. Unknown holds
                // remain read-only; there is never a production fallback.
                match livewall::complete_staging_install() {
                    Ok(cleared) => {
                        if cleared {
                            match livewall::staging::record_completion_receipt() {
                                Ok(()) => tracing::info!(
                                    "Verified staging target cleared the durable installation reservation"
                                ),
                                Err(error) => {
                                    tracing::warn!(%error,"verified staging completion receipt could not be retained");
                                }
                            }
                        }
                        if let Err(reason) = updater::start_staging(self.mtm()) {
                            tracing::warn!(%reason,"isolated staging updater unavailable");
                        }
                    }
                    Err(error) => tracing::warn!(%error,"isolated staging install remains unresolved"),
                }
                ui::launched();
                return;
            }
            match livewall::review_production_install() {
                Ok(()) => updater::start(self.mtm()),
                Err(error) => tracing::warn!(%error,"Production update installation remains unresolved"),
            }
            ui::launched();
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

#[allow(
    clippy::too_many_lines,
    reason = "keep the ordered startup checks, socket ownership, App installation and runtime shutdown visibly in one path"
)]
pub(super) fn run(mode: &Mode) -> ExitCode {
    init_logging(mode.isolated());
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::error!("must run on the main thread");
        return ExitCode::FAILURE;
    };

    let (paths, socket_path) = match mode.paths() {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(%error,"startup identity unavailable");
            return ExitCode::FAILURE;
        }
    };
    let control = match ControlLock::acquire(paths.control_dir()) {
        Ok(lock) => Arc::new(lock),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            if running_socket(&socket_path) {
                println!("already running");
                return ExitCode::SUCCESS;
            }
            tracing::error!("LiveWall data directory is already in use by another process.");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            tracing::error!(%error, "cannot acquire LiveWall data directory owner lock");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = mode.verify() {
        tracing::error!(%error,"isolated startup identity changed");
        return ExitCode::FAILURE;
    }
    let _ = SOCKET_PATH.set(socket_path.clone());

    let listener = match prepare(&socket_path) {
        Ok(BindOutcome::Bound(listener)) => listener,
        Ok(BindOutcome::AlreadyRunning) => {
            println!("already running");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            tracing::error!(%error, socket = %socket_path.display(), "cannot bind socket");
            return ExitCode::FAILURE;
        }
    };
    let _socket_guard = SocketGuard(socket_path.clone());
    let startup = match mode.bootstrap(&control, &paths) {
        Ok(startup) => startup,
        Err(error) => {
            if error
                .get_ref()
                .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<LegacyRecoveryRequired>)
            {
                tracing::error!(%error, "Legacy profile initialization refused; recovery evidence was retained.");
                // The ordinary GUI owner gets a fixed refusal before the
                // App, Engine, workers, cleanup or native desktop setters run.
                // Isolated and test-support invocations never open this modal.
                if !mode.isolated()
                    && !cfg!(any(test, feature = "test-support"))
                    && control.verified_default_profile_for_notice()
                {
                    show_legacy_recovery_notice(mtm);
                }
            } else {
                tracing::error!(%error, "LiveWall storage is unavailable; reconnect the configured media volume or restore the original library manifest. No data was reset.");
            }
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = mode.verify() {
        tracing::error!(%error,"isolated startup identity changed");
        return ExitCode::FAILURE;
    }
    let paths = &startup.paths;
    // Production preserves existing cleanup. Staging refuses unsupported
    // journals/scratch during its own guarded bootstrap, never broadly purges.
    if !mode.isolated() && !startup.update_held() {
        if let Err(error) = paths.reset_incoming() {
            tracing::warn!(%error, "cannot reset the incoming directory");
        }
        paths.discard_unfinished();
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start tokio runtime");
            return ExitCode::FAILURE;
        }
    };

    let adopted = {
        let _guard = runtime.enter();
        tokio::net::UnixListener::from_std(listener)
    };
    let listener = match adopted {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%error, "cannot adopt socket");
            return ExitCode::FAILURE;
        }
    };

    {
        let _guard = runtime.enter();
        // The menu bar item is created with the App. Without an application object
        // AppKit stops the process on macOS 15 when nothing else has made one before.
        let _ = NSApplication::sharedApplication(mtm);
        let (app, warnings) = match mode.app(startup, Arc::clone(&control), mtm) {
            Ok(value) => value,
            Err(error) => {
                tracing::error!(%error,"App startup refused");
                return ExitCode::FAILURE;
            }
        };
        install(app);
        for warning in warnings {
            tracing::warn!(%warning, "store");
        }

        runtime.spawn(serve(listener));
        runtime.spawn(watch_signals());

        ui::show_in_dock(mtm, false);
        if let Err(error) = ui::install(mtm) {
            tracing::error!(%error, "cannot build the library window");
            return ExitCode::FAILURE;
        }
        let application = NSApplication::sharedApplication(mtm);
        let delegate = Delegate::new(mtm, mode.isolated());
        application.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        application.run();
    }

    cleanup(&socket_path);
    runtime.shutdown_timeout(Duration::from_secs(2));
    return ExitCode::SUCCESS;
}

// A startup refusal, not a recovery command. Use the system language rather
// than opening the old profile's settings; no path or payload enters the UI.
fn show_legacy_recovery_notice(mtm: MainThreadMarker) {
    let preferred: Vec<_> = NSLocale::preferredLanguages().to_vec().iter().map(ToString::to_string).collect();
    let strings = Strings::new(select_language(None, &preferred));
    let _application = NSApplication::sharedApplication(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(&strings.get("Original wallpaper recovery required")));
    alert.setInformativeText(&NSString::from_str(&strings.get(
        "LiveWall could not verify original wallpaper recovery for an older or incompletely initialized profile. The library, media and recovery journal have not been reset. Preserve the original app, profile and verified backup. Do not delete the journal or consider quitting an older release proof of restoration. Seek supervised recovery before upgrading.",
    )));
    alert.addButtonWithTitle(&NSString::from_str(&strings.get("OK")));
    let _ = alert.runModal();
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
