//! Opt-in native IPC conversion fault regressions. Use generated synthetic
//! media and the already guarded disposable test-support save-fault hook.
//! Never apply wallpaper, operate the system Lock Screen, or modify originals.
mod support;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use livewall::proto::{ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};
use support::Sandbox;
use uuid::Uuid;

const WIDE: [u8; 70] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x7b, 0x40, 0xe8, 0xdd, 0x00, 0x00, 0x00, 0x0d, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0x00, 0x04, 0xff, 0x01, 0x07, 0x00, 0x01, 0xff, 0xe2, 0x23, 0x9e,
    0x59, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn request(value: Value) -> Request {
    serde_json::from_value(value).expect("well-formed test request")
}

fn error(app: &Sandbox, request: Request) -> ErrorCode {
    let ResponseBody::Err(body) = app.request(request).body else { panic!("unexpected success") };
    body.code
}

fn read_value(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn manifest_file(app: &Sandbox) -> PathBuf {
    app.data_dir().join("library.json")
}

fn journal(app: &Sandbox) -> PathBuf {
    app.data_dir().join("media-conversion.json")
}

fn visible_item(app: &Sandbox, id: &str) -> Value {
    app.ok(Request::LibraryList)["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .expect("visible synthetic item")
        .clone()
}

fn saved_item(app: &Sandbox, id: &str) -> Value {
    read_value(&manifest_file(app))["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .expect("durable synthetic item")
        .clone()
}

fn path(row: &Value) -> PathBuf {
    PathBuf::from(row["path"].as_str().unwrap())
}

fn property_status(app: &Sandbox, recovery: bool) {
    let status = app.ok(request(json!({"cmd":"persistence-get"})));
    assert_eq!(status["library-dirty"], false, "conversion is a transaction: {status}");
    assert_eq!(status["settings-dirty"], false, "unexpected settings state: {status}");
    assert_eq!(status["recovery-required"], recovery, "incorrect recovery state: {status}");
    if recovery {
        assert!(status["error"].as_str().is_some_and(|error| !error.is_empty()));
    } else {
        assert!(status["error"].is_null());
    }
}

fn idle(app: &Sandbox) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if app.ok(request(json!({"cmd":"storage-get"})))["media-jobs-idle"] == true {
            return;
        }
        assert!(Instant::now() < deadline, "synthetic media workers did not settle");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn inactive(app: &Sandbox) {
    let state = app.ok(Request::Status);
    assert_eq!(state["current"], json!(null));
    assert_eq!(state["playing"], 0);
}

fn fault(app: &Sandbox, point: &str) -> PathBuf {
    assert!(matches!(point, "library-before" | "library-after"));
    // Arm only once all initial import/thumbnail tasks for this fixture have
    // finished; no real profile or unrelated saves may consume our marker.
    idle(app);
    let root = app.data_dir().canonicalize().unwrap();
    assert!(root.starts_with(app.path().canonicalize().unwrap()));
    let marker = root.join("test-save-fault");
    assert!(!marker.exists());
    fs::write(&marker, point).unwrap();
    marker
}

#[derive(Debug, PartialEq, Eq)]
struct FileSnapshot {
    bytes: Vec<u8>,
    identity: (u64, u64),
    modified: (i64, i64),
    mode: u32,
}

fn snapshot(path: &Path) -> FileSnapshot {
    let metadata = fs::symlink_metadata(path).unwrap();
    assert!(metadata.is_file(), "not a regular synthetic file");
    FileSnapshot {
        bytes: fs::read(path).unwrap(),
        identity: (metadata.dev(), metadata.ino()),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        mode: metadata.mode(),
    }
}

struct Media {
    id: String,
    source: PathBuf,
    source_before: FileSnapshot,
    owned: PathBuf,
    owned_before: FileSnapshot,
    playlist: Value,
}

impl Media {
    fn import(app: &Sandbox, source: PathBuf) -> Self {
        let source_before = snapshot(&source);
        let report = app.ok(Request::LibraryAdd { paths: vec![source.to_string_lossy().into_owned()], folder: None });
        assert_eq!(report["added"], 1, "synthetic import: {report}");
        let id = report["results"][0]["id"].as_str().unwrap().to_owned();
        let initial = visible_item(app, &id);
        assert!(initial["media_revision"].is_null(), "legacy import must start unversioned");
        let owned = path(&initial);
        assert_ne!(owned.canonicalize().unwrap(), source.canonicalize().unwrap());
        let owned_before = snapshot(&owned);
        let created = app.ok(request(json!({"cmd":"playlist-create","name":"Conversion members","items":[id]})));
        let playlist = app.ok(Request::PlaylistList)["playlists"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == created["id"])
            .unwrap()
            .clone();
        idle(app);
        Self { id, source, source_before, owned, owned_before, playlist }
    }

    fn assert_original_and_members(&self, app: &Sandbox) {
        assert_eq!(snapshot(&self.source), self.source_before, "external original changed");
        let lists = app.ok(Request::PlaylistList);
        let current =
            lists["playlists"].as_array().unwrap().iter().find(|row| row["id"] == self.playlist["id"]).unwrap();
        assert_eq!(current, &self.playlist);
    }

    fn assert_before(&self, app: &Sandbox, before: &[u8]) {
        assert_eq!(fs::read(manifest_file(app)).unwrap(), before);
        assert_eq!(path(&visible_item(app, &self.id)), self.owned);
        assert_eq!(snapshot(&self.owned), self.owned_before, "old managed media was modified");
        assert!(!journal(app).exists(), "successful rollback must retire its own journal");
        property_status(app, false);
        self.assert_original_and_members(app);
        inactive(app);
    }
}

fn new_path(app: &Sandbox, id: &str, extension: &str, old: &Path) -> PathBuf {
    let item = saved_item(app, id);
    let revision = Uuid::parse_str(item["media_revision"].as_str().expect("new owned media revision")).unwrap();
    assert!(!revision.is_nil());
    let path = path(&item);
    assert_ne!(path, old, "an immutable revision must never overwrite the prior owned leaf");
    let expected_name = format!("{id}--{revision}");
    assert_eq!(path.file_stem().and_then(std::ffi::OsStr::to_str), Some(expected_name.as_str()));
    assert_eq!(path.extension().and_then(std::ffi::OsStr::to_str), Some(extension));
    assert!(path.canonicalize().unwrap().starts_with(app.data_dir().join("Wallpapers").canonicalize().unwrap()));
    assert!(fs::symlink_metadata(&path).unwrap().is_file());
    path
}

fn configure(app: &Sandbox) {
    app.ok(Request::SettingsSet { patch: json!({"copy_added_files":true,"optimize_on_import":false}) });
}

fn image_fixture(app: &Sandbox, name: &str) -> Media {
    let source = app.path().join(name);
    fs::write(&source, WIDE).unwrap();
    Media::import(app, source)
}

fn assert_dimensions(app: &Sandbox, id: &str, width: u32, height: u32) {
    let row = visible_item(app, id);
    assert_eq!(row["width"], width);
    assert_eq!(row["height"], height);
    let probe = app.ok(Request::Probe { path: row["path"].as_str().unwrap().to_owned() });
    assert_eq!(probe["probe"]["width"], width);
    assert_eq!(probe["probe"]["height"], height);
    assert_eq!(probe["probe"]["decodable"], true);
}

fn rotate(media: &Media) -> Request {
    Request::Rotate { id: media.id.clone(), turns: 1 }
}

fn assert_recovery_blocks_mutations(app: &Sandbox) {
    property_status(app, true);
    assert!(matches!(error(app, request(json!({"cmd":"persistence-retry"}))), ErrorCode::Busy | ErrorCode::Internal));
    assert!(matches!(
        error(app, Request::FolderCreate { name: "must await reopen".into() }),
        ErrorCode::Busy | ErrorCode::Internal
    ));
    inactive(app);
}

#[test]
#[ignore = "native disposable non-square PNG conversion pre-commit fault and durable immutable revision; no desktop apply"]
fn image_rotation_before_manifest_fault_preserves_exact_old_media_then_successfully_revises() {
    let app = Sandbox::new("rotate-before-fault");
    app.prepare_no_playback_profile();
    app.launch_save_faults();
    configure(&app);
    let media = image_fixture(&app, "wide.png");
    assert_dimensions(&app, &media.id, 2, 1);
    let baseline = fs::read(manifest_file(&app)).unwrap();
    let marker = fault(&app, "library-before");
    assert_eq!(error(&app, rotate(&media)), ErrorCode::Internal);
    assert!(!marker.exists());
    media.assert_before(&app, &baseline);
    assert_dimensions(&app, &media.id, 2, 1);
    assert_eq!(fs::read_dir(app.data_dir().join("Wallpapers")).unwrap().count(), 1);
    app.quit();

    app.launch_save_faults();
    media.assert_before(&app, &baseline);
    app.ok(rotate(&media));
    let revised = new_path(&app, &media.id, "png", &media.owned);
    assert_eq!(path(&visible_item(&app, &media.id)), revised);
    assert_dimensions(&app, &media.id, 1, 2);
    assert!(!media.owned.exists(), "only successful committed conversion may retire old owned media");
    assert!(!journal(&app).exists());
    property_status(&app, false);
    media.assert_original_and_members(&app);
    inactive(&app);
    idle(&app);
    let saved = fs::read(manifest_file(&app)).unwrap();
    app.quit();

    app.launch_save_faults();
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), saved);
    assert_eq!(path(&visible_item(&app, &media.id)), revised);
    assert_dimensions(&app, &media.id, 1, 2);
    assert!(!media.owned.exists());
    media.assert_original_and_members(&app);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable image revision post-rename ambiguity and restart journal recovery; no desktop apply"]
fn image_rotation_after_manifest_fault_retains_both_versions_until_authoritative_restart() {
    let app = Sandbox::new("rotate-after-fault");
    app.prepare_no_playback_profile();
    app.launch_save_faults();
    configure(&app);
    let media = image_fixture(&app, "wide.png");
    assert_dimensions(&app, &media.id, 2, 1);
    let before = fs::read(manifest_file(&app)).unwrap();
    let sentinel = app.data_dir().join("Wallpapers/unrelated-fixture.txt");
    fs::write(&sentinel, b"never delete unrelated file").unwrap();
    let marker = fault(&app, "library-after");
    assert_eq!(error(&app, rotate(&media)), ErrorCode::Internal);
    assert!(!marker.exists());
    assert_recovery_blocks_mutations(&app);
    let revised = new_path(&app, &media.id, "png", &media.owned);
    let committed = fs::read(manifest_file(&app)).unwrap();
    assert_ne!(committed, before, "after-rename fixture has actually persisted new authority");
    assert_eq!(saved_item(&app, &media.id)["width"], 1);
    assert_eq!(saved_item(&app, &media.id)["height"], 2);
    let revised_before = snapshot(&revised);
    assert_eq!(snapshot(&media.owned), media.owned_before);
    assert_eq!(snapshot(&media.source), media.source_before);
    assert!(journal(&app).is_file(), "ambiguous commit requires retained recovery journal");
    assert_eq!(fs::read(&sentinel).unwrap(), b"never delete unrelated file");
    app.quit();
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), committed);
    assert_eq!(snapshot(&media.owned), media.owned_before);
    assert_eq!(snapshot(&revised), revised_before);
    assert!(journal(&app).is_file());

    app.launch_save_faults();
    property_status(&app, false);
    assert_eq!(path(&visible_item(&app, &media.id)), revised);
    assert_dimensions(&app, &media.id, 1, 2);
    assert_eq!(snapshot(&revised), revised_before);
    assert!(!media.owned.exists(), "startup may retire only the proven losing version");
    assert!(!journal(&app).exists());
    assert_eq!(fs::read(&sentinel).unwrap(), b"never delete unrelated file");
    media.assert_original_and_members(&app);
    inactive(&app);
    app.quit();
}

fn gif_fixture(app: &Sandbox, name: &str) -> Media {
    // Existing scripts/fixtures.sh generated a tiny local multi-frame GIF.
    // Missing fixture is an explicit test failure, never an apparent pass.
    let generated = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/anim.gif");
    let source = app.path().join(name);
    fs::copy(generated, &source).expect("run scripts/fixtures.sh before opt-in native conversion tests");
    let media = Media::import(app, source);
    let item = visible_item(app, &media.id);
    assert_eq!(item["kind"], "gif");
    assert_eq!(item["needs_optimize"], true);
    media
}

fn optimize(app: &Sandbox, id: &str, expected: &str) {
    app.ok(Request::Optimize { id: id.into() });
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let status = app.ok(Request::OptimizeStatus { id: id.into() });
        if matches!(status["state"].as_str(), Some("done" | "failed" | "cancelled")) {
            assert_eq!(status["state"], expected, "actual terminal job report: {status}");
            return;
        }
        assert!(Instant::now() < deadline, "synthetic conversion never completed: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "native disposable generated GIF to MP4 optimize pre/post manifest fault and restart; no playback, local fixture only"]
fn gif_optimization_retains_original_versions_on_failures_and_recovers_committed_revision() {
    let app = Sandbox::new("optimize-conversion-faults");
    app.prepare_no_playback_profile();
    app.launch_save_faults();
    configure(&app);
    let a = gif_fixture(&app, "first.gif");
    let b = gif_fixture(&app, "second.gif");
    let initial = fs::read(manifest_file(&app)).unwrap();
    let first = fault(&app, "library-before");
    optimize(&app, &a.id, "failed");
    assert!(!first.exists());
    a.assert_before(&app, &initial);
    assert_eq!(visible_item(&app, &a.id)["needs_optimize"], true);
    idle(&app);

    optimize(&app, &a.id, "done");
    let first_revision = new_path(&app, &a.id, "mp4", &a.owned);
    let first_snapshot = snapshot(&first_revision);
    assert!(!a.owned.exists());
    assert_eq!(visible_item(&app, &a.id)["kind"], "video");
    assert_eq!(visible_item(&app, &a.id)["optimized"], true);
    assert_eq!(visible_item(&app, &a.id)["needs_optimize"], false);
    assert!(!journal(&app).exists());
    a.assert_original_and_members(&app);

    let second = fault(&app, "library-after");
    optimize(&app, &b.id, "failed");
    assert!(!second.exists());
    assert_recovery_blocks_mutations(&app);
    let second_revision = new_path(&app, &b.id, "mp4", &b.owned);
    let second_snapshot = snapshot(&second_revision);
    assert_eq!(saved_item(&app, &b.id)["kind"], "video");
    assert_eq!(saved_item(&app, &b.id)["optimized"], true);
    assert_eq!(snapshot(&b.owned), b.owned_before);
    assert_eq!(snapshot(&b.source), b.source_before);
    assert_eq!(snapshot(&a.source), a.source_before);
    assert_eq!(snapshot(&first_revision), first_snapshot);
    assert!(journal(&app).is_file());
    let committed = fs::read(manifest_file(&app)).unwrap();
    app.quit();
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), committed);
    assert_eq!(snapshot(&b.owned), b.owned_before);
    assert!(journal(&app).is_file());

    app.launch_save_faults();
    property_status(&app, false);
    assert!(!journal(&app).exists());
    assert!(!a.owned.exists() && !b.owned.exists());
    for (media, revised, prior) in [(&a, &first_revision, &first_snapshot), (&b, &second_revision, &second_snapshot)] {
        let item = visible_item(&app, &media.id);
        assert_eq!(item["kind"], "video");
        assert_eq!(item["optimized"], true);
        assert_eq!(item["needs_optimize"], false);
        assert_eq!(path(&item), *revised);
        assert_eq!(snapshot(revised), *prior);
        let probe = app.ok(Request::Probe { path: revised.to_string_lossy().into_owned() });
        assert_eq!(probe["probe"]["decodable"], true);
        media.assert_original_and_members(&app);
    }
    inactive(&app);
    app.quit();
}
