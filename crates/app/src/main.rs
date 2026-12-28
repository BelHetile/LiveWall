use std::io::IsTerminal;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use livewall::{
    App, BindOutcome, ControlLock, Event, Paths, cleanup, install, post, prepare, proto, serve, sound, ui, updater,
    with,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSApplicationDelegate, NSApplicationTerminateReply};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSURL};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;

static SOCKET_PATH: OnceLock<PathBuf> = OnceLock::new();

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            updater::start(self.mtm());
            ui::launched();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _application: &NSApplication, _visible: bool) -> bool {
            ui::reopen();
            true
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            ui::open_urls(&urls.to_vec());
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
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        return unsafe { msg_send![super(this), init] };
    }
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(sound::QUESTION) {
        return sound::answer();
    }
    init_logging();
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::error!("must run on the main thread");
        return ExitCode::FAILURE;
    };

    let paths = Paths::detect();
    let socket_path = proto::socket_path();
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
    let startup = match control.bootstrap(&paths) {
        Ok(startup) => startup,
        Err(error) => {
            tracing::error!(%error, "LiveWall storage is unavailable; reconnect the configured media volume or restore the original library manifest. No data was reset.");
            return ExitCode::FAILURE;
        }
    };
    let paths = &startup.paths;
    // Not before manifest/root ownership and the socket have both been validated.
    if let Err(error) = paths.reset_incoming() {
        tracing::warn!(%error, "cannot reset the incoming directory");
    }
    paths.discard_unfinished();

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
        let (app, warnings) = App::from_startup(startup, Arc::clone(&control), mtm);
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
        let delegate = Delegate::new(mtm);
        application.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        application.run();
    }

    cleanup(&socket_path);
    runtime.shutdown_timeout(Duration::from_secs(2));
    return ExitCode::SUCCESS;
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

fn init_logging() {
    let oslog = tracing_oslog::OsLogger::new("io.github.belhetile.livewall", "engine");
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_filter(tracing_subscriber::filter::LevelFilter::WARN);
    let subscriber = tracing_subscriber::registry().with(oslog).with(stderr);
    let _ = tracing::subscriber::set_global_default(subscriber);
}
