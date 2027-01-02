//! Disposable native Sparkle host. Run only from the isolated QA bundle created by qa-sparkle.sh.
//! No `LiveWall` desktop engine, user library, login item, global hotkey or production updater is started.

#[cfg(not(all(feature = "test-support", target_os = "macos")))]
fn main() -> std::process::ExitCode {
    eprintln!("The updater QA host requires macOS and the test-support feature.");
    std::process::ExitCode::FAILURE
}

#[cfg(all(feature = "test-support", target_os = "macos"))]
fn main() -> std::process::ExitCode {
    native::run()
}

#[cfg(all(feature = "test-support", target_os = "macos"))]
mod native {
    use std::cell::RefCell;
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    use livewall::updater;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType, NSButton, NSTextField,
        NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

    struct Context {
        build: String,
        log: PathBuf,
    }

    fn invalid(reason: &str) -> io::Error {
        io::Error::other(reason)
    }

    fn context() -> io::Result<Context> {
        let exe = std::env::current_exe()?.canonicalize()?;
        let app =
            exe.parent().and_then(Path::parent).and_then(Path::parent).ok_or_else(|| invalid("not a QA bundle"))?;
        let root = app.parent().ok_or_else(|| invalid("not a QA root"))?;
        let canonical_temp = std::env::temp_dir().canonicalize()?;
        let temp_parent = root.parent().ok_or_else(|| invalid("not a QA root"))?;
        if exe.file_name().and_then(|name| name.to_str()) != Some("LiveWallUpdaterQA")
            || app.file_name().and_then(|name| name.to_str()) != Some("LiveWallUpdaterQA.app")
            || !root
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("livewall-updater-qa."))
            || (temp_parent != canonical_temp && temp_parent != Path::new("/private/tmp"))
        {
            return Err(invalid("refusing to run outside the isolated QA host bundle"));
        }
        let state = root.join("state");
        if !state.is_dir() || state.canonicalize()? != state {
            return Err(invalid("missing canonical QA state directory"));
        }
        let marker = state.join("marker.txt");
        if !fs::symlink_metadata(&marker)?.is_file() || marker.canonicalize()? != marker {
            return Err(invalid("missing isolated QA marker"));
        }
        let log = state.join("launches.tsv");
        match fs::symlink_metadata(&log) {
            Ok(metadata) if !metadata.is_file() || log.canonicalize()? != log => {
                return Err(invalid("invalid QA launch log"));
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let build_marker = app.join("Contents/Resources/QA-build");
        if !fs::symlink_metadata(&build_marker)?.is_file() || build_marker.canonicalize()? != build_marker {
            return Err(invalid("invalid QA build marker path"));
        }
        let build = fs::read_to_string(build_marker)?.trim().to_owned();
        if build.is_empty() || build.len() > 12 || !build.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid("invalid QA build marker"));
        }
        return Ok(Context { build, log });
    }

    struct HostIvars {
        context: Context,
        window: RefCell<Option<Retained<NSWindow>>>,
        status: RefCell<Option<Retained<NSTextField>>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = HostIvars]
        struct Host;

        unsafe impl NSObjectProtocol for Host {}

        unsafe impl NSApplicationDelegate for Host {
            #[unsafe(method(applicationDidFinishLaunching:))]
            fn did_launch(&self, _notification: &NSNotification) {
                let result = updater::start_test(self.mtm());
                let text = match result {
                    Ok(()) => "Native Sparkle QA updater ready",
                    Err(reason) => reason,
                };
                self.record("launch", &format!("{result:?}"));
                self.show(text, result.is_ok());
            }

            #[unsafe(method(applicationWillTerminate:))]
            fn will_terminate(&self, _notification: &NSNotification) {
                self.record("terminate", "normal termination");
                updater::stopping(self.mtm());
            }
        }

        impl Host {
            #[unsafe(method(checkQA:))]
            fn check_qa(&self, _sender: &AnyObject) {
                let mtm = self.mtm();
                self.record("check", &format!("available={} can_check={}", updater::available(mtm), updater::can_check(mtm)));
                let result = updater::check(mtm);
                self.record("check_result", &format!("{result:?}"));
                self.set_status(match result { Ok(()) => "Native update check requested", Err(reason) => reason });
            }

            #[unsafe(method(toggleAutoQA:))]
            fn toggle_qa(&self, _sender: &AnyObject) {
                let mtm = self.mtm();
                let result = updater::set_automatically_checks(mtm, !updater::automatically_checks(mtm));
                let state = format!("automatic checks: {}", updater::automatically_checks(mtm));
                self.record("automatic", &format!("{result:?} {state}"));
                self.set_status(&state);
            }

            #[unsafe(method(quitQA:))]
            fn quit_qa(&self, _sender: &AnyObject) {
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
        }
    );

    impl Host {
        fn new(mtm: MainThreadMarker, context: Context) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(HostIvars {
                context,
                window: RefCell::new(None),
                status: RefCell::new(None),
            });
            unsafe { msg_send![super(this), init] }
        }

        fn record(&self, event: &str, detail: &str) {
            let context = &self.ivars().context;
            let safe = detail.replace(['\n', '\r', '\t'], " ");
            let result = OpenOptions::new()
                .create(true)
                .append(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&context.log)
                .and_then(|mut file| {
                    if !file.metadata()?.is_file() {
                        return Err(invalid("invalid QA log file"));
                    }
                    writeln!(file, "{}\t{}\t{}\t{}", context.build, std::process::id(), event, safe)
                });
            if let Err(error) = result {
                eprintln!("QA launch log unavailable: {error}");
            }
        }

        fn set_status(&self, text: &str) {
            if let Some(status) = self.ivars().status.borrow().as_ref() {
                status.setStringValue(&NSString::from_str(text));
            }
        }

        #[allow(deprecated)]
        fn show(&self, text: &str, ready: bool) {
            let mtm = self.mtm();
            let bounds = CGRect::new(CGPoint::ZERO, CGSize::new(500.0, 144.0));
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    bounds,
                    NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            unsafe { window.setReleasedWhenClosed(false) };
            window
                .setTitle(&NSString::from_str(&format!("LiveWall Updater QA — build {}", self.ivars().context.build)));
            let body = NSView::new(mtm);
            body.setFrame(bounds);
            let status = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            status.setFrame(CGRect::new(CGPoint::new(20.0, 94.0), CGSize::new(460.0, 24.0)));
            body.addSubview(&status);
            self.ivars().status.replace(Some(status));
            let actions = [
                ("Check for Updates…", sel!(checkQA:), 20.0, 166.0),
                ("Toggle QA auto checks", sel!(toggleAutoQA:), 198.0, 174.0),
                ("Quit QA", sel!(quitQA:), 384.0, 96.0),
            ];
            for (index, (title, action, x, width)) in actions.into_iter().enumerate() {
                let button = unsafe {
                    NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(self), Some(action), mtm)
                };
                button.setFrame(CGRect::new(CGPoint::new(x, 32.0), CGSize::new(width, 32.0)));
                button.setEnabled(ready || index == 2);
                body.addSubview(&button);
            }
            window.setContentView(Some(&body));
            window.center();
            window.makeKeyAndOrderFront(None);
            self.ivars().window.replace(Some(window));
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }
    }

    pub fn run() -> ExitCode {
        let Ok(context) = context() else {
            eprintln!("Refusing to start updater QA outside its disposable host/profile.");
            return ExitCode::FAILURE;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return ExitCode::FAILURE;
        };
        let app = NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        let host = Host::new(mtm, context);
        app.setDelegate(Some(ProtocolObject::from_ref(&*host)));
        app.run();
        return ExitCode::SUCCESS;
    }
}
