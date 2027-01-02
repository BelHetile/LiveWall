//! A wallpaper on a disk that is pulled out while it plays. The disk is a small image made by this test.
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use livewall::proto::{ApplyTarget, Request};
use serde_json::{Value, json};
use support::{Guard, POLL, Sandbox, TAKEOVER_TIMEOUT};

const NAME: &str = "LiveWallE2E";
/// The video is three seconds long, so this is several times through it.
const WATCH: Duration = Duration::from_secs(14);

struct Disk {
    image: PathBuf,
    volume: PathBuf,
}

impl Disk {
    fn new(image: PathBuf) -> Self {
        let disk = Self { image, volume: Path::new("/Volumes").join(NAME) };
        disk.pull_out();
        let image = disk.image.to_str().expect("path");
        assert!(hdiutil(&["create", "-size", "40m", "-fs", "APFS", "-volname", NAME, image]), "no disk image");
        disk.plug_in();
        return disk;
    }

    fn plug_in(&self) {
        let attached = (0..5).any(|_| {
            let attached = hdiutil(&["attach", "-nobrowse", self.image.to_str().expect("path")]);
            if !attached {
                std::thread::sleep(Duration::from_secs(1));
            }
            return attached;
        });
        assert!(attached && self.volume.is_dir(), "the disk image is not there");
    }

    fn pull_out(&self) {
        hdiutil(&["detach", "-force", self.volume.to_str().expect("path")]);
        assert!(!self.volume.exists(), "the disk image is still there");
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        hdiutil(&["detach", "-force", self.volume.to_str().expect("path")]);
    }
}

fn hdiutil(args: &[&str]) -> bool {
    return Command::new("hdiutil").args(args).arg("-quiet").status().is_ok_and(|status| status.success());
}

fn windows(app: &Sandbox) -> Vec<Value> {
    return app.ok(Request::Windows)["windows"].as_array().expect("windows").clone();
}

fn is_shown(app: &Sandbox, id: &str) -> bool {
    let windows = windows(app);
    return !windows.is_empty() && windows.iter().all(|window| window["item"] == id && window["ready"] == true);
}

fn wait(app: &Sandbox, limit: Duration, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what}: {:?}", windows(app));
        std::thread::sleep(POLL);
    }
}

#[test]
#[ignore = "pulls out a disk image with the wallpaper of this Mac; use a disposable profile with no other LiveWall running"]
fn a_wallpaper_goes_on_after_its_disk_was_away() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/clip-h264-720p60.mp4");
    assert!(fixture.is_file(), "missing fixture: run scripts/fixtures.sh");
    let guard = Guard::capture();
    let app = Sandbox::new("disk");
    let disk = Disk::new(app.path().join("disk.dmg"));
    let source = disk.volume.join("film.mp4");
    std::fs::copy(&fixture, &source).expect("copy to the disk");

    app.launch();
    app.ok(Request::SettingsSet { patch: json!({"copy_added_files":false}) });
    let added = app.ok(Request::LibraryAdd { paths: vec![source.to_string_lossy().into_owned()], folder: None });
    let id = added["results"][0]["id"].as_str().expect("linked video").to_owned();
    app.ok(Request::Apply { item: Some(id.clone()), target: ApplyTarget::Default, transition: None });
    wait(&app, TAKEOVER_TIMEOUT, "the video does not play", || is_shown(&app, &id));

    // Even for a moment it takes every open file along. What is loaded goes on, then nothing comes any more.
    disk.pull_out();
    disk.plug_in();
    wait(&app, Duration::from_secs(5), "the video did not come back", || is_shown(&app, &id));
    let until = Instant::now() + WATCH;
    while Instant::now() < until {
        assert!(is_shown(&app, &id), "the video stopped: {:?}", windows(&app));
        std::thread::sleep(POLL);
    }

    // The picture of macOS is better than a black window.
    disk.pull_out();
    wait(&app, Duration::from_secs(40), "a window without a file", || windows(&app).is_empty());
    disk.plug_in();
    wait(&app, Duration::from_secs(10), "the video did not come back later", || is_shown(&app, &id));
    app.quit();
    drop(guard);
}
