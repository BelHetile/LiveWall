//! Test-support-only native save faults. All files and media are synthetic,
//! isolated below the disposable control directory; never fill a disk or alter
//! permissions/actual settings of the installed user's app.
mod support;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use livewall::proto::{ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};
use support::Sandbox;

fn request(value: Value) -> Request {
    serde_json::from_value(value).expect("well-formed request")
}

fn error(app: &Sandbox, request: Request) -> ErrorCode {
    let ResponseBody::Err(body) = app.request(request).body else { panic!("unexpected success") };
    body.code
}

fn status(app: &Sandbox, library: bool, settings: bool, recovery: bool) {
    let report = app.ok(request(json!({"cmd":"persistence-get"})));
    assert_eq!(report["library-dirty"], library, "persistence: {report}");
    assert_eq!(report["settings-dirty"], settings, "persistence: {report}");
    assert_eq!(report["recovery-required"], recovery, "persistence: {report}");
    if library || settings || recovery {
        assert!(report["error"].as_str().is_some_and(|error| !error.is_empty()), "no error signal: {report}");
    } else {
        assert!(report["error"].is_null(), "stale error signal: {report}");
    }
}

fn retry() -> Request {
    // Serialization is shared with the actual CLI/native UI contract.
    request(json!({"cmd":"persistence-retry"}))
}

fn fault(app: &Sandbox, point: &str) -> PathBuf {
    assert!(matches!(point, "library-before" | "library-after" | "settings-before" | "settings-after"));
    let root = app.data_dir().canonicalize().unwrap();
    assert!(root.starts_with(app.path().canonicalize().unwrap()));
    let marker = root.join("test-save-fault");
    assert!(!marker.exists(), "previous one-shot fault was not consumed");
    fs::write(&marker, point).unwrap();
    marker
}

fn consumed(marker: &Path) {
    assert!(!marker.exists(), "the injected fault must be one-shot");
}

fn setting_patch(enabled: bool) -> Request {
    Request::SettingsSet { patch: json!({"copy_added_files":enabled}) }
}

fn settings_file(app: &Sandbox) -> PathBuf {
    app.data_dir().join("settings.json")
}

fn manifest_file(app: &Sandbox) -> PathBuf {
    app.data_dir().join("library.json")
}

fn read_value(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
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

fn import(app: &Sandbox, path: &Path) -> String {
    let response = app.ok(Request::LibraryAdd { paths: vec![path.to_string_lossy().into_owned()], folder: None });
    assert_eq!(response["added"], 1, "import: {response}");
    response["results"][0]["id"].as_str().unwrap().to_owned()
}

fn inactive(app: &Sandbox) {
    let report = app.ok(Request::Status);
    assert_eq!(report["current"], json!(null));
    assert_eq!(report["playing"], 0);
}

#[derive(Debug, PartialEq, Eq)]
struct FileSnapshot {
    bytes: Vec<u8>,
    identity: (u64, u64),
    modified: (i64, i64),
    mode: u32,
}

fn file_snapshot(path: &Path) -> FileSnapshot {
    let meta = fs::symlink_metadata(path).unwrap();
    assert!(meta.is_file(), "not a regular synthetic file");
    FileSnapshot {
        bytes: fs::read(path).unwrap(),
        identity: (meta.dev(), meta.ino()),
        modified: (meta.mtime(), meta.mtime_nsec()),
        mode: meta.mode(),
    }
}

fn assert_retry(app: &Sandbox) {
    let report = app.ok(retry());
    assert_eq!(report["library-dirty"], false);
    assert_eq!(report["settings-dirty"], false);
    assert_eq!(report["recovery-required"], false);
    status(app, false, false, false);
}

#[test]
#[ignore = "native disposable save faults, no desktop apply or user settings writes"]
fn ordinary_settings_and_library_save_faults_report_dirty_and_retry_exact_snapshot() {
    let app = Sandbox::new("durable-save");
    app.launch_save_faults();
    // Ensure an actual existing saved settings snapshot, rather than a default
    // inferred from a missing file.
    app.ok(setting_patch(false));
    app.ok(setting_patch(true));
    let settings = settings_file(&app);
    let initial_settings = fs::read(&settings).unwrap();
    let first = fault(&app, "settings-before");
    assert_eq!(error(&app, setting_patch(false)), ErrorCode::Internal);
    consumed(&first);
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], false);
    assert_eq!(fs::read(&settings).unwrap(), initial_settings);
    status(&app, false, true, false);

    // Explicit retry is also a fallible save; failure must not clear dirty.
    let again = fault(&app, "settings-before");
    assert_eq!(error(&app, retry()), ErrorCode::Internal);
    consumed(&again);
    assert_eq!(fs::read(&settings).unwrap(), initial_settings);
    status(&app, false, true, false);
    assert_retry(&app);
    assert_eq!(read_value(&settings)["copy_added_files"], false);

    // Failure after the actual rename means the changed snapshot already
    // exists. Signal uncertainty and let the explicit retry re-save that
    // same state rather than restoring something stale.
    let after_settings = fault(&app, "settings-after");
    assert_eq!(error(&app, setting_patch(true)), ErrorCode::Internal);
    consumed(&after_settings);
    assert_eq!(read_value(&settings)["copy_added_files"], true);
    status(&app, false, true, false);
    assert_retry(&app);

    let source = app.write_png_named("metadata-only.png");
    let original = file_snapshot(&source);
    let id = import(&app, &source);
    let initial = visible_item(&app, &id);
    let media = PathBuf::from(initial["path"].as_str().unwrap());
    let media_before = file_snapshot(&media);
    let durable_before = fs::read(manifest_file(&app)).unwrap();
    let rename = |title: &str| Request::LibraryRename { id: id.clone(), title: title.into() };
    let before_library = fault(&app, "library-before");
    assert_eq!(error(&app, rename("Unsaved in memory")), ErrorCode::Internal);
    consumed(&before_library);
    assert_eq!(visible_item(&app, &id)["title"], "Unsaved in memory");
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), durable_before);
    status(&app, true, false, false);
    assert_retry(&app);
    assert_eq!(saved_item(&app, &id)["title"], "Unsaved in memory");

    let after_library = fault(&app, "library-after");
    assert_eq!(error(&app, rename("After rename ambiguity")), ErrorCode::Internal);
    consumed(&after_library);
    assert_eq!(saved_item(&app, &id)["title"], "After rename ambiguity");
    status(&app, true, false, false);
    assert_retry(&app);
    assert_eq!(file_snapshot(&source), original);
    assert_eq!(file_snapshot(&media), media_before);
    inactive(&app);
    app.quit();

    app.launch_save_faults();
    status(&app, false, false, false);
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], true);
    assert_eq!(visible_item(&app, &id)["title"], "After rename ambiguity");
    assert_eq!(file_snapshot(&source), original);
    assert_eq!(file_snapshot(&media), media_before);
    inactive(&app);
    app.quit();

    // The test-support binary without its explicit isolated fault-enable
    // environment must never consume the marker or manufacture a save error.
    app.launch();
    let disabled = fault(&app, "settings-before");
    app.ok(setting_patch(false));
    assert_eq!(read_value(&settings)["copy_added_files"], false);
    assert!(disabled.exists());
    fs::remove_file(disabled).unwrap();
    status(&app, false, false, false);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable revision edit persistence faults; no wallpaper assignment"]
fn unsaved_playlist_revision_is_visible_and_retry_does_not_duplicate_or_revert_edits() {
    let app = Sandbox::new("durable-playlist");
    app.launch_save_faults();
    let a = import(&app, &app.write_png_named("first.png"));
    let b = import(&app, &app.write_png_named("second.png"));
    let list = app.ok(request(json!({"cmd":"playlist-create","name":"Fault fixture","items":[a,b]})));
    let id = list["id"].as_str().unwrap();
    let rev = list["revision"].as_u64().unwrap();
    let baseline = fs::read(manifest_file(&app)).unwrap();
    let marker = fault(&app, "library-before");
    let edit = request(json!({"cmd":"playlist-update","id":id,"expected-revision":rev,
        "name":"New unsaved playlist","items":[b,a]}));
    assert_eq!(error(&app, edit), ErrorCode::Internal);
    consumed(&marker);
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), baseline);
    status(&app, true, false, false);
    let lists = app.ok(Request::PlaylistList);
    let pending = &lists["playlists"][0];
    assert_eq!(pending["id"], id);
    assert_eq!(pending["revision"], rev + 1);
    assert_eq!(pending["name"], "New unsaved playlist");
    assert_eq!(pending["items"], json!([b, a]));
    let stale = request(json!({"cmd":"playlist-update","id":id,"expected-revision":rev,"name":"Old client"}));
    assert_eq!(error(&app, stale), ErrorCode::Invalid);
    assert_eq!(app.ok(Request::PlaylistList), lists);
    assert_retry(&app);
    let saved = read_value(&manifest_file(&app));
    assert_eq!(saved["playlists"].as_array().unwrap().len(), 1);
    assert_eq!(saved["playlists"][0]["revision"], rev + 1);
    assert_eq!(saved["playlists"][0]["items"], json!([b, a]));
    inactive(&app);
    app.quit();

    app.launch_save_faults();
    status(&app, false, false, false);
    assert_eq!(app.ok(Request::PlaylistList), lists);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable transactional removal and before/after durable rename faults; preserves originals"]
fn transactional_remove_retains_all_bytes_on_failure_and_freezes_after_rename_until_restart() {
    let app = Sandbox::new("durable-remove");
    app.launch_save_faults();
    app.ok(setting_patch(true));
    let managed_input = app.write_png_named("managed-input.png");
    let managed_original = file_snapshot(&managed_input);
    let managed = import(&app, &managed_input);
    let owned = PathBuf::from(visible_item(&app, &managed)["path"].as_str().unwrap());
    let owned_snapshot = file_snapshot(&owned);
    let thumbnail = app.data_dir().join("Thumbs").join(format!("{managed}.jpg"));
    let thumb_snapshot = file_snapshot(&thumbnail);
    app.ok(setting_patch(false));
    let external_input = app.write_png_named("external-original.png");
    let external_original = file_snapshot(&external_input);
    let external = import(&app, &external_input);
    let before = fs::read(manifest_file(&app)).unwrap();
    let remove = || Request::LibraryRemove { ids: vec![managed.clone(), external.clone()] };
    let assert_bytes = || {
        assert_eq!(file_snapshot(&managed_input), managed_original);
        assert_eq!(file_snapshot(&owned), owned_snapshot);
        assert_eq!(file_snapshot(&thumbnail), thumb_snapshot);
        assert_eq!(file_snapshot(&external_input), external_original);
    };

    let first = fault(&app, "library-before");
    assert_eq!(error(&app, remove()), ErrorCode::Internal);
    consumed(&first);
    status(&app, false, false, false);
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), before);
    assert_eq!(app.ok(Request::LibraryList)["items"].as_array().unwrap().len(), 2);
    assert_bytes();

    // Simulate ambiguous acknowledgment after the actual manifest rename.
    // Committed media must not be deleted on this error path; reopening
    // resolves the persisted authority while leaving old orphan data intact.
    let second = fault(&app, "library-after");
    assert_eq!(error(&app, remove()), ErrorCode::Internal);
    consumed(&second);
    status(&app, false, false, true);
    assert_eq!(read_value(&manifest_file(&app))["items"], json!([]));
    let committed = fs::read(manifest_file(&app)).unwrap();
    assert_bytes();
    assert!(matches!(error(&app, retry()), ErrorCode::Internal | ErrorCode::Busy));
    assert!(matches!(
        error(&app, Request::FolderCreate { name: "must wait recovery".into() }),
        ErrorCode::Internal | ErrorCode::Busy
    ));
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), committed);
    assert_bytes();
    inactive(&app);
    app.quit();
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), committed);
    assert_bytes();

    app.launch_save_faults();
    status(&app, false, false, false);
    assert_eq!(app.ok(Request::LibraryList)["items"], json!([]));
    assert_bytes();

    // Successful ordinary removal remains functional after recovery; only
    // the newly owned synthetic copy is deleted, never the source original.
    app.ok(setting_patch(true));
    let new = import(&app, &managed_input);
    let new_owned = PathBuf::from(visible_item(&app, &new)["path"].as_str().unwrap());
    assert_ne!(new_owned, owned);
    assert_eq!(app.ok(Request::LibraryRemove { ids: vec![new] })["removed"], 1);
    assert!(!new_owned.exists());
    assert_bytes();
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable simultaneous dirty documents and partial retry; no desktop or global settings changes"]
fn retry_commits_one_dirty_document_and_retains_the_other_on_a_second_failure() {
    let app = Sandbox::new("durable-partial-retry");
    app.launch_save_faults();
    app.ok(setting_patch(false));
    app.ok(setting_patch(true));
    let source = app.write_png_named("partial-retry.png");
    let original = file_snapshot(&source);
    let id = import(&app, &source);
    let saved_library = fs::read(manifest_file(&app)).unwrap();
    let saved_settings = fs::read(settings_file(&app)).unwrap();
    let first = fault(&app, "library-before");
    assert_eq!(
        error(&app, Request::LibraryRename { id: id.clone(), title: "Pending title".into() }),
        ErrorCode::Internal
    );
    consumed(&first);
    status(&app, true, false, false);
    let second = fault(&app, "settings-before");
    assert_eq!(error(&app, setting_patch(false)), ErrorCode::Internal);
    consumed(&second);
    status(&app, true, true, false);
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), saved_library);
    assert_eq!(fs::read(settings_file(&app)).unwrap(), saved_settings);

    // Retry should successfully commit the library, then fail only the
    // settings save. A library success must not consume a settings fault.
    let third = fault(&app, "settings-before");
    assert_eq!(error(&app, retry()), ErrorCode::Internal);
    consumed(&third);
    status(&app, false, true, false);
    assert_eq!(saved_item(&app, &id)["title"], "Pending title");
    assert_eq!(fs::read(settings_file(&app)).unwrap(), saved_settings);
    let saved_once = fs::read(manifest_file(&app)).unwrap();
    assert_retry(&app);
    assert_eq!(read_value(&settings_file(&app))["copy_added_files"], false);
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), saved_once);
    assert_eq!(file_snapshot(&source), original);
    inactive(&app);
    app.quit();

    app.launch_save_faults();
    status(&app, false, false, false);
    assert_eq!(visible_item(&app, &id)["title"], "Pending title");
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], false);
    assert_eq!(file_snapshot(&source), original);
    inactive(&app);
    app.quit();
}
