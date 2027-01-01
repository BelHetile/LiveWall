mod support;

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use livewall::proto::{ApplyTarget, Request};
use support::{Guard, POLL, RESTORE_TIMEOUT, Sandbox, TAKEOVER_TIMEOUT, await_pictures, current_pictures};

fn main() -> ExitCode {
    if std::env::var("LW_E2E").as_deref() != Ok("1") {
        println!("e2e_desktop: skipped (set LW_E2E=1 to run)");
        return ExitCode::SUCCESS;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures");
    let fixture = root.join("clip-hevc-1080p30.mp4");
    assert!(fixture.is_file(), "missing fixture: run scripts/fixtures.sh");
    let guard = Guard::capture();
    assert!(!guard.pictures.is_empty(), "cannot observe original desktop pictures");
    for crash in [false, true] {
        let sandbox = Sandbox::new(if crash { "crash" } else { "clean" });
        let originals = guard.pictures.clone();
        sandbox.launch();
        let id = apply(&sandbox, &fixture);
        await_surface(&sandbox, &id);
        // A live window may have a companion static picture, depending on the desktop and permissions.
        if crash {
            sandbox.kill9();
            sandbox.launch();
            await_surface(&sandbox, &id);
        }
        sandbox.quit();
        assert!(!sandbox.socket().exists(), "control socket remains after quit");
        await_pictures(&originals, RESTORE_TIMEOUT);
        assert_eq!(current_pictures(), originals, "static pictures changed");
    }
    println!("e2e_desktop: visible window identity and clean exit verified; pixels tested by installed-app suite");
    ExitCode::SUCCESS
}

fn apply(sandbox: &Sandbox, path: &Path) -> String {
    let source = path.to_string_lossy().into_owned();
    let result = sandbox.ok(Request::LibraryAdd { paths: vec![source], folder: None });
    let id = result["results"][0]["id"].as_str().expect("imported ID").to_owned();
    sandbox.ok(Request::Apply { item: Some(id.clone()), target: ApplyTarget::Default, transition: None });
    id
}

fn await_surface(sandbox: &Sandbox, id: &str) {
    let deadline = Instant::now() + TAKEOVER_TIMEOUT;
    loop {
        let current = sandbox.ok(Request::Current);
        let report = sandbox.ok(Request::Windows);
        let visible =
            report["windows"].as_array().expect("windows").iter().any(|w| {
                w["item"] == id && w["active"] == true && w["ready"] == true && w["is_on_active_space"] == true
            });
        if current["item"] == id && current["ready"] == true && visible {
            return;
        }
        assert!(Instant::now() < deadline, "no visible ready surface for {id}: {current}, {report}");
        std::thread::sleep(POLL);
    }
}
