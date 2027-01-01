//! Opt-in native IPC regressions for owned media and external references.
//! All paths and child processes are isolated temporary fixtures. No playable
//! item is applied to a desktop, and no global shortcut is triggered.
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use livewall::proto::{ErrorCode, Request, Response, ResponseBody};
use serde_json::{Value, json};
use support::{Sandbox, send};

fn request(value: Value) -> Request {
    serde_json::from_value(value).expect("well-formed request")
}

fn refused(app: &Sandbox, request: Request) -> ErrorCode {
    let ResponseBody::Err(body) = app.request(request).body else { panic!("unexpected success") };
    body.code
}

fn import(app: &Sandbox, path: &Path, folder: Option<String>) -> String {
    let report = app.ok(Request::LibraryAdd { paths: vec![path.to_string_lossy().into_owned()], folder });
    assert_eq!(report["added"], 1, "synthetic import: {report}");
    report["results"][0]["id"].as_str().expect("imported UUID").to_owned()
}

fn row(app: &Sandbox, id: &str) -> Value {
    app.ok(Request::LibraryList)["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id)
        .expect("visible item")
        .clone()
}

fn inactive(app: &Sandbox) {
    let state = app.ok(Request::Status);
    assert_eq!(state["current"], json!(null));
    assert_eq!(state["playing"], 0);
}

/// Run only an explicitly named synthetic raw app subprocess and require a
/// bounded exit. If a regression starts a second app, stop that exact child,
/// never send Quit to another process sharing the same socket, or kill by name.
fn bounded_start_failure(data: &Path, socket: &Path, log: &Path) -> (ExitStatus, String) {
    let output = fs::File::create(log).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_LiveWall"))
        .env("LIVEWALL_DATA_DIR", data)
        .env("LIVEWALL_SOCKET", socket)
        .env_remove("LIVEWALL_TEST_UNLOCKED")
        .stdin(Stdio::null())
        .stdout(Stdio::from(output.try_clone().unwrap()))
        .stderr(Stdio::from(output))
        .spawn()
        .expect("spawn exact isolated child");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return (status, fs::read_to_string(log).unwrap_or_default());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("second isolated child did not exit in time");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "native disposable control root; tests bounded second-process refusal, no desktop apply"]
fn control_root_has_one_writer_even_with_a_different_socket_or_alias() {
    let app = Sandbox::new("storage-single-writer");
    app.launch();
    let source = app.write_png_named("control-root.png");
    let id = import(&app, &source, None);
    let initial = row(&app, &id);
    let data = app.data_dir();
    let manifest = fs::read(data.join("library.json")).unwrap();
    let public_sentinel = data.join("Incoming").join("active-test-sentinel");
    let private_sentinel = data.join("private/Incoming").join("active-test-sentinel");
    fs::write(&public_sentinel, b"public synthetic in-flight sentinel").unwrap();
    fs::write(&private_sentinel, b"private synthetic in-flight sentinel").unwrap();

    let assert_unchanged = || {
        assert_eq!(fs::read(data.join("library.json")).unwrap(), manifest);
        assert_eq!(fs::read(&public_sentinel).unwrap(), b"public synthetic in-flight sentinel");
        assert_eq!(fs::read(&private_sentinel).unwrap(), b"private synthetic in-flight sentinel");
        assert_eq!(row(&app, &id), initial);
        assert_eq!(fs::read(&source).unwrap(), support::PNG);
        inactive(&app);
    };

    let (same, _) = bounded_start_failure(&data, &app.socket(), &app.path().join("same-socket.log"));
    assert!(same.success(), "existing same control/socket should be harmless");
    assert_unchanged();

    let other_socket = app.path().join("other.sock");
    let (other, _) = bounded_start_failure(&data, &other_socket, &app.path().join("other-socket.log"));
    assert!(!other.success(), "another socket cannot open the same control root for writing");
    assert!(send(&other_socket, Request::Status, Duration::from_millis(200)).is_none());
    assert_unchanged();

    let alias = app.path().join("control-alias");
    std::os::unix::fs::symlink(&data, &alias).unwrap();
    let alias_socket = app.path().join("alias.sock");
    let (aliased, _) = bounded_start_failure(&alias, &alias_socket, &app.path().join("alias-socket.log"));
    assert!(!aliased.success(), "canonical alias cannot open a competing control writer");
    assert!(send(&alias_socket, Request::Status, Duration::from_millis(200)).is_none());
    assert_unchanged();

    app.quit();
    app.launch();
    assert_eq!(row(&app, &id), initial);
    inactive(&app);
    app.quit();
}

fn storage_get(app: &Sandbox) -> Value {
    app.ok(request(json!({"cmd":"storage-get"})))
}

fn plan_request(parent: &Path) -> Request {
    request(json!({"cmd":"storage-plan","parent":parent.to_string_lossy()}))
}

fn migrate_request(plan_id: &str, consent: bool) -> Request {
    request(json!({"cmd":"storage-migrate","plan":plan_id,"consent":consent}))
}

// Background source validation and thumbnail work can temporarily hold the
// storage quiescence gate. Busy is a safe refusal; only retry that exact code
// for a bounded fixture period, never retry an invalid/failed transaction.
fn when_idle(app: &Sandbox, make_request: impl Fn() -> Request) -> Response {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let response = app.request(make_request());
        if !matches!(&response.body, ResponseBody::Err(body) if body.code == ErrorCode::Busy) {
            return response;
        }
        assert!(Instant::now() < deadline, "storage never became idle");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn plan_refused(app: &Sandbox, parent: &Path) -> ErrorCode {
    let ResponseBody::Err(body) = when_idle(app, || plan_request(parent)).body else {
        panic!("unexpected storage plan success")
    };
    body.code
}

fn start_migration(app: &Sandbox, id: &str) -> Response {
    when_idle(app, || migrate_request(id, true))
}

fn migration_refused(app: &Sandbox, id: &str) -> ErrorCode {
    let ResponseBody::Err(body) = start_migration(app, id).body else { panic!("unexpected migration success") };
    body.code
}

fn cancel_request(plan_id: &str) -> Request {
    request(json!({"cmd":"storage-cancel","plan":plan_id}))
}

fn manifest_file(app: &Sandbox) -> PathBuf {
    app.data_dir().join("library.json")
}

fn manifest_value(app: &Sandbox) -> Value {
    serde_json::from_slice(&fs::read(manifest_file(app)).unwrap()).unwrap()
}

fn manifest_item<'a>(library: &'a Value, id: &str) -> &'a Value {
    library["items"].as_array().unwrap().iter().find(|item| item["id"] == id).unwrap()
}

fn path_from(item: &Value) -> PathBuf {
    PathBuf::from(item["path"].as_str().expect("item path"))
}

fn plan_id(plan: &Value) -> &str {
    plan["id"].as_str().expect("storage plan id")
}

fn planned_path(plan: &Value) -> PathBuf {
    PathBuf::from(plan["target"].as_str().expect("new owned target"))
}

fn set_copy(app: &Sandbox, enabled: bool) {
    app.ok(Request::SettingsSet { patch: json!({"copy_added_files":enabled}) });
}

struct ManagedFixture {
    id: String,
    path: PathBuf,
    bytes: Vec<u8>,
    private: bool,
}

impl ManagedFixture {
    fn new(app: &Sandbox, id: String, private: bool) -> Self {
        let path = path_from(&row(app, &id));
        let bytes = fs::read(&path).unwrap();
        Self { id, path, bytes, private }
    }

    fn assert_backup(&self) {
        assert_eq!(fs::read(&self.path).unwrap(), self.bytes, "old verified backup must remain");
    }
}

struct MediaFixture {
    public_source: PathBuf,
    private_source: PathBuf,
    external_source: PathBuf,
    external_id: String,
    managed: [ManagedFixture; 2],
    playlist: String,
}

impl MediaFixture {
    fn create(app: &Sandbox) -> Self {
        let public_source = app.write_png_named("public-original.png");
        let private_source = app.write_png_named("private-original.png");
        let external_source = app.write_png_named("external-original.png");
        let public = import(app, &public_source, None);
        let folder =
            app.ok(Request::FolderCreate { name: "Migration fixture vault".into() })["id"].as_str().unwrap().to_owned();
        app.ok(Request::FolderLock { id: folder.clone(), locked: Some(true), hidden: None });
        // Creating a newly locked folder intentionally relocks the whole app.
        assert_eq!(
            refused(
                app,
                Request::LibraryAdd {
                    paths: vec![private_source.to_string_lossy().into_owned()],
                    folder: Some(folder.clone()),
                }
            ),
            ErrorCode::Locked
        );
        app.quit();
        app.launch_unlocked();
        let private = import(app, &private_source, Some(folder));
        set_copy(app, false);
        let external_id = import(app, &external_source, None);
        set_copy(app, true);
        let external = row(app, &external_id);
        assert_eq!(external["storage"]["kind"], "external-reference");
        assert_eq!(path_from(&external), external_source.canonicalize().unwrap());
        let list = app.ok(request(json!({"cmd":"playlist-create","name":"Migration members",
            "items":[public,private,external_id]})));
        let playlist = list["id"].as_str().unwrap().to_owned();
        let managed = [ManagedFixture::new(app, public, false), ManagedFixture::new(app, private, true)];
        Self { public_source, private_source, external_source, external_id, managed, playlist }
    }

    fn assert_sources(&self) {
        for media in &self.managed {
            media.assert_backup();
        }
        for source in [&self.public_source, &self.private_source, &self.external_source] {
            assert_eq!(fs::read(source).unwrap(), support::PNG);
        }
    }

    fn assert_reopened(&self, app: &Sandbox) {
        for media in &self.managed {
            let item = row(app, &media.id);
            assert_ne!(path_from(&item), media.path);
            assert_eq!(fs::read(path_from(&item)).unwrap(), media.bytes);
        }
        let external = row(app, &self.external_id);
        assert_eq!(path_from(&external), self.external_source.canonicalize().unwrap());
        assert_eq!(external["storage"]["kind"], "external-reference");
        let lists = app.ok(Request::PlaylistList);
        let list = lists["playlists"].as_array().unwrap().iter().find(|row| row["id"] == self.playlist).unwrap();
        assert_eq!(list["items"], json!([self.managed[0].id, self.managed[1].id, self.external_id]));
        self.assert_sources();
        inactive(app);
    }
}

fn valid_plan(app: &Sandbox, parent: &Path, media: &MediaFixture) -> Value {
    let before = fs::read(manifest_file(app)).unwrap();
    let ResponseBody::Ok { data: plan } = when_idle(app, || plan_request(parent)).body else {
        panic!("valid synthetic storage plan was refused")
    };
    let target = planned_path(&plan);
    assert_eq!(target.parent().unwrap().canonicalize().unwrap(), parent.canonicalize().unwrap());
    assert_eq!(
        Path::new(plan["old-root"].as_str().unwrap()).canonicalize().unwrap(),
        Path::new(storage_get(app)["media-base"].as_str().unwrap()).canonicalize().unwrap()
    );
    assert!(!target.exists(), "dry run may not create the destination");
    let bytes: u64 = media.managed.iter().map(|fixture| fixture.bytes.len() as u64).sum();
    assert_eq!(plan["files"], 2, "only tracked managed media, not external references or caches");
    assert_eq!(plan["bytes"], bytes);
    assert!(plan["free-bytes"].as_u64().unwrap() >= bytes);
    assert_eq!(fs::read(manifest_file(app)).unwrap(), before);
    plan
}

fn assert_preflights_refuse_unsafe_roots_and_sources(app: &Sandbox, parent: &Path, media: &MediaFixture) {
    let data = app.data_dir();
    let alias = app.path().join("selected-parent-alias");
    std::os::unix::fs::symlink(parent, &alias).unwrap();
    let file = app.path().join("regular-file-not-parent");
    fs::write(&file, b"unrelated regular file").unwrap();
    let manifest = fs::read(manifest_file(app)).unwrap();
    for invalid in [
        app.path().join("missing-parent"),
        data.clone(),
        data.join("Wallpapers"),
        app.path().to_path_buf(),
        alias,
        file,
    ] {
        assert_eq!(plan_refused(app, &invalid), ErrorCode::Invalid, "invalid target {}", invalid.display());
        assert_eq!(fs::read(manifest_file(app)).unwrap(), manifest);
        media.assert_sources();
    }
    let hardlink = app.path().join("unsafe-owned-hardlink.png");
    fs::hard_link(&media.managed[0].path, &hardlink).unwrap();
    assert_eq!(plan_refused(app, parent), ErrorCode::Invalid, "multiply-linked owned source may not migrate");
    assert_eq!(fs::read(&hardlink).unwrap(), media.managed[0].bytes);
    fs::remove_file(hardlink).unwrap();
    assert_eq!(fs::read(manifest_file(app)).unwrap(), manifest);
    media.assert_sources();
}

/// Storage migration is asynchronous. Wait only for this tiny isolated
/// fixture's explicit terminal state; a silent stall is a test failure.
fn terminal_storage(app: &Sandbox) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let state = storage_get(app);
        match state["phase"].as_str() {
            Some("failed" | "cancelled" | "restart-required" | "recovery-required") => return state,
            Some("copying") => {}
            other => panic!("unexpected migration phase {other:?}: {state}"),
        }
        assert!(Instant::now() < deadline, "migration never reached a terminal state: {state}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn assert_cancel_stale_and_occupied_plans(app: &Sandbox, parent: &Path, media: &MediaFixture) {
    let original = fs::read(manifest_file(app)).unwrap();
    let cancelled = valid_plan(app, parent, media);
    assert_eq!(refused(app, migrate_request(plan_id(&cancelled), false)), ErrorCode::ConsentRequired);
    app.ok(cancel_request(plan_id(&cancelled)));
    assert_eq!(storage_get(app)["phase"], "cancelled");
    assert_eq!(migration_refused(app, plan_id(&cancelled)), ErrorCode::Invalid);
    assert!(!planned_path(&cancelled).exists());
    assert_eq!(fs::read(manifest_file(app)).unwrap(), original);

    let stale = valid_plan(app, parent, media);
    app.ok(Request::LibraryRename { id: media.managed[0].id.clone(), title: "Edited after dry run".into() });
    let after_rename = fs::read(manifest_file(app)).unwrap();
    assert_eq!(migration_refused(app, plan_id(&stale)), ErrorCode::Invalid);
    assert!(!planned_path(&stale).exists(), "stale plan must not publish files");
    assert_eq!(fs::read(manifest_file(app)).unwrap(), after_rename);

    let occupied = valid_plan(app, parent, media);
    let collision = planned_path(&occupied);
    fs::create_dir(&collision).unwrap();
    let sentinel = collision.join("user-owned-collision.txt");
    fs::write(&sentinel, b"never overwrite or clean unrelated directory").unwrap();
    let ack = start_migration(app, plan_id(&occupied));
    match ack.body {
        ResponseBody::Err(body) => assert!(matches!(body.code, ErrorCode::Invalid | ErrorCode::Internal)),
        ResponseBody::Ok { .. } => assert_eq!(terminal_storage(app)["phase"], "failed"),
    }
    assert_eq!(fs::read(&sentinel).unwrap(), b"never overwrite or clean unrelated directory");
    assert_eq!(fs::read(manifest_file(app)).unwrap(), after_rename);
    media.assert_sources();
}

fn assert_new_owned_media(before: &Value, after: &Value, target: &Path, media: &MediaFixture) {
    use std::os::macos::fs::MetadataExt as MacMetadataExt;
    use std::os::unix::fs::PermissionsExt;

    let root = &after["media_root"];
    let recorded = PathBuf::from(root["path"].as_str().unwrap());
    assert_eq!(recorded.canonicalize().unwrap(), target.canonicalize().unwrap());
    assert!(root["owner"].is_string() && root["generation"].is_string());
    let marker: Value = serde_json::from_slice(&fs::read(recorded.join(".livewall-storage.json")).unwrap()).unwrap();
    assert_eq!(marker["version"], 1);
    assert_eq!(marker["owner"], root["owner"]);
    assert_eq!(marker["generation"], root["generation"]);
    assert_eq!(marker["state"], "ready");
    assert_eq!(marker["files"], 2);
    assert_eq!(marker["bytes"], media.managed.iter().map(|item| item.bytes.len() as u64).sum::<u64>());
    assert_eq!(marker["digest"].as_str().unwrap().len(), 64);
    assert!(recorded.join("private/.metadata_never_index").is_file());
    for name in ["Wallpapers", "private", "private/Wallpapers"] {
        let metadata = fs::metadata(recorded.join(name)).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        if name == "private" {
            assert_ne!(metadata.st_flags() & libc::UF_HIDDEN, 0);
        }
    }
    for fixture in &media.managed {
        let updated = manifest_item(after, &fixture.id);
        let new_path = path_from(updated);
        assert_ne!(new_path, fixture.path);
        let directory = recorded.join(if fixture.private { "private/Wallpapers" } else { "Wallpapers" });
        assert_eq!(new_path.parent().unwrap().canonicalize().unwrap(), directory.canonicalize().unwrap());
        assert_eq!(fs::read(&new_path).unwrap(), fixture.bytes);
        assert_eq!(fs::metadata(&new_path).unwrap().permissions().mode() & 0o777, 0o600);
        let mut expected = manifest_item(before, &fixture.id).clone();
        expected["path"] = updated["path"].clone();
        assert_eq!(*updated, expected, "migration changed item metadata besides managed path");
    }
    assert_eq!(manifest_item(after, &media.external_id), manifest_item(before, &media.external_id));
    for field in ["playlists", "folders", "placement"] {
        assert_eq!(after[field], before[field], "migration changed {field}");
    }
    media.assert_sources();
}

/// Without the folder of the wallpapers the app does not start. A damaged or missing library is put aside, and no
/// wallpaper is touched: with the old file back, everything is there again.
fn assert_start_never_loses_media(app: &Sandbox, media: &MediaFixture, parent: &Path, target: &Path, manifest: &[u8]) {
    let data = app.data_dir();
    let scratch = data.join("private/Incoming").join("must-not-delete-on-failed-start");
    fs::write(&scratch, b"synthetic pending scratch").unwrap();
    let offline = parent.join("temporarily-unavailable-fixture-root");
    fs::rename(target, &offline).unwrap();
    let denied_socket = app.path().join("missing-root.sock");
    let (missing, _) = bounded_start_failure(&data, &denied_socket, &app.path().join("missing-root.log"));
    assert!(!missing.success(), "missing configured root must fail closed");
    assert!(!target.exists(), "startup must not silently recreate missing configured root");
    assert_eq!(fs::read(manifest_file(app)).unwrap(), manifest);
    assert_eq!(fs::read(&scratch).unwrap(), b"synthetic pending scratch");
    media.assert_sources();
    fs::rename(&offline, target).unwrap();

    let damaged = b"{damaged synthetic manifest";
    fs::write(manifest_file(app), damaged).unwrap();
    assert_empty_start(app, media);
    assert_eq!(damaged_copies(&data), [damaged.to_vec()], "the damaged library must be kept");
    fs::write(manifest_file(app), manifest).unwrap();

    let saved = app.path().join("temporarily-missing-manifest");
    fs::rename(manifest_file(app), &saved).unwrap();
    assert_empty_start(app, media);
    assert_eq!(fs::read(&saved).unwrap(), manifest);
    fs::rename(saved, manifest_file(app)).unwrap();
}

fn assert_empty_start(app: &Sandbox, media: &MediaFixture) {
    app.launch_unlocked();
    assert_eq!(app.ok(Request::LibraryList)["items"], json!([]));
    inactive(app);
    app.quit();
    media.assert_sources();
}

fn damaged_copies(data: &Path) -> Vec<Vec<u8>> {
    let inside = |folder: PathBuf| fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    inside(data.to_path_buf())
        .filter(|path| path.file_name().unwrap().to_str().unwrap().starts_with("library-damaged-"))
        .flat_map(inside)
        .map(|path| fs::read(path).unwrap())
        .collect()
}

#[test]
#[ignore = "native disposable control/media roots, explicit synthetic migration only; never applies wallpaper"]
fn storage_dry_run_and_confirm_copy_only_owned_media_keep_old_backup_and_restart() {
    use std::os::unix::fs::PermissionsExt;

    let app = Sandbox::new("storage-migration");
    app.launch_unlocked();
    let media = MediaFixture::create(&app);
    let data = app.data_dir();
    let parent = app.path().join("selected-media-parent");
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    let sentinel = parent.join("unrelated-existing-data.txt");
    fs::write(&sentinel, b"not LiveWall-owned").unwrap();
    let parent_mode = fs::metadata(&parent).unwrap().permissions().mode();
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(plan_refused(&app, &parent), ErrorCode::Locked, "private managed media requires unlock");
    assert_eq!(storage_get(&app)["plan"], json!(null));
    app.quit();
    app.launch_unlocked();
    assert_preflights_refuse_unsafe_roots_and_sources(&app, &parent, &media);
    assert_cancel_stale_and_occupied_plans(&app, &parent, &media);
    let fresh = valid_plan(&app, &parent, &media);
    let target = planned_path(&fresh);
    let before = manifest_value(&app);
    let public_thumb = data.join("Thumbs").join(format!("{}.jpg", media.managed[0].id));
    let private_thumb = data.join("private/Thumbs").join(format!("{}.jpg", media.managed[1].id));
    let public_bytes = fs::read(&public_thumb).unwrap();
    let private_bytes = fs::read(&private_thumb).unwrap();
    let ResponseBody::Ok { data: ack } = start_migration(&app, plan_id(&fresh)).body else {
        panic!("valid confirmed migration was refused")
    };
    assert_eq!(ack["id"], plan_id(&fresh));
    assert_eq!(ack["phase"], "copying");
    let terminal = terminal_storage(&app);
    assert_eq!(terminal["phase"], "restart-required", "migration failed: {terminal}");
    assert_eq!(terminal["restart-required"], true);
    let persisted = fs::read(manifest_file(&app)).unwrap();
    let after = manifest_value(&app);
    assert_eq!(terminal["media-root"], after["media_root"]);
    assert_eq!(after["media_root"]["generation"], plan_id(&fresh));
    assert_new_owned_media(&before, &after, &target, &media);
    assert_eq!(fs::read(&public_thumb).unwrap(), public_bytes);
    assert_eq!(fs::read(&private_thumb).unwrap(), private_bytes);
    assert_eq!(fs::read(&sentinel).unwrap(), b"not LiveWall-owned");
    assert_eq!(fs::metadata(&parent).unwrap().permissions().mode(), parent_mode);
    assert_eq!(
        refused(&app, Request::LibraryRename { id: media.managed[0].id.clone(), title: "must wait restart".into() }),
        ErrorCode::Busy
    );
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), persisted);
    inactive(&app);
    app.quit();

    app.launch_unlocked();
    assert_eq!(storage_get(&app)["phase"], "idle");
    assert_eq!(storage_get(&app)["media-root"], after["media_root"]);
    media.assert_reopened(&app);
    app.quit();
    assert_start_never_loses_media(&app, &media, &parent, &target, &persisted);
    app.launch_unlocked();
    assert_eq!(manifest_value(&app), after);
    media.assert_reopened(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable malformed legacy managed paths; verifies ownership refusal without changing external paths"]
fn legacy_managed_labels_do_not_authorize_mutating_outside_wrong_uuid_symlink_or_hardlink_paths() {
    use std::os::unix::fs::MetadataExt;

    let app = Sandbox::new("storage-forged-legacy");
    let data = app.data_dir();
    let media = data.join("Wallpapers");
    fs::create_dir_all(&media).unwrap();
    let external = app.write_png_named("legacy-external.png");
    let external_meta = fs::metadata(&external).unwrap();
    let ids = [
        "00000000-0000-0000-0000-000000000011",
        "00000000-0000-0000-0000-000000000012",
        "00000000-0000-0000-0000-000000000013",
        "00000000-0000-0000-0000-000000000014",
        "00000000-0000-0000-0000-000000000015",
    ];
    let unrelated = media.join("00000000-0000-0000-0000-000000000099.png");
    fs::write(&unrelated, support::PNG).unwrap();
    let symlink = media.join(format!("{}.png", ids[2]));
    std::os::unix::fs::symlink(&external, &symlink).unwrap();
    let hardlink = media.join(format!("{}.png", ids[3]));
    fs::hard_link(&external, &hardlink).unwrap();
    let missing = media.join(format!("{}.png", ids[4]));
    let paths = [&external, &unrelated, &symlink, &hardlink, &missing];
    // Legacy storage default is Managed, but a forged serialized path and
    // claimed availability cannot authorize a native filesystem operation.
    let items: Vec<_> = ids
        .iter()
        .zip(paths)
        .map(|(id, path)| {
            json!({
                "id":id,"kind":"image","path":path,"title":"Legacy fixture",
                "added_at":"1970-01-01T00:00:00Z","playable":true,"availability":"available"
            })
        })
        .collect();
    fs::write(
        data.join("library.json"),
        serde_json::to_vec(&json!({"v":1,"items":items,"folders":[],"placement":{}})).unwrap(),
    )
    .unwrap();
    app.launch_unlocked();
    for id in ids {
        let item = row(&app, id);
        assert_eq!(item["availability"], "unavailable");
        assert_eq!(item["effective-playable"], false);
        assert_eq!(item["playable"], true);
        assert_eq!(refused(&app, Request::Rotate { id: id.into(), turns: 1 }), ErrorCode::Invalid);
        assert_eq!(refused(&app, Request::Optimize { id: id.into() }), ErrorCode::Invalid);
    }
    let vault =
        app.ok(Request::FolderCreate { name: "Unsafe fixture destination".into() })["id"].as_str().unwrap().to_owned();
    app.ok(Request::FolderLock { id: vault.clone(), locked: Some(true), hidden: None });
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    assert_eq!(
        refused(&app, Request::LibraryMove { ids: ids.clone(), folder: Some(vault.clone()) }),
        ErrorCode::Locked
    );
    app.quit();
    app.launch_unlocked();
    assert_eq!(refused(&app, Request::LibraryMove { ids: ids.clone(), folder: Some(vault) }), ErrorCode::Invalid);
    assert_eq!(app.ok(Request::LibraryRemove { ids })["removed"], 5);
    assert!(app.ok(Request::LibraryList)["items"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(&external).unwrap(), support::PNG);
    assert_eq!(fs::read(&unrelated).unwrap(), support::PNG);
    assert!(fs::symlink_metadata(&symlink).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&hardlink).unwrap(), support::PNG);
    assert_eq!(fs::metadata(&external).unwrap().ino(), external_meta.ino());
    assert_eq!(fs::metadata(&hardlink).unwrap().ino(), external_meta.ino());
    assert!(!missing.exists());
    inactive(&app);
    app.quit();

    app.launch();
    assert!(app.ok(Request::LibraryList)["items"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(&external).unwrap(), support::PNG);
    assert_eq!(fs::read(&unrelated).unwrap(), support::PNG);
    assert!(fs::symlink_metadata(&symlink).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&hardlink).unwrap(), support::PNG);
    inactive(&app);
    app.quit();
}

fn web_property(app: &Sandbox, id: &str, name: &str) -> Value {
    app.ok(Request::Properties { item: id.into() })
        .as_array()
        .unwrap()
        .iter()
        .find(|property| property["name"] == name)
        .expect("author property")
        .get("value")
        .unwrap()
        .clone()
}

fn set_web_property(id: &str, name: &str, path: Option<&Path>) -> Request {
    Request::SetProperty { item: id.into(), name: name.into(), value: path.map(|path| json!(path.to_string_lossy())) }
}

fn public_chosen_empty(web: &Path) {
    let chosen = web.join("livewall-files");
    if chosen.exists() {
        assert_eq!(fs::read_dir(chosen).unwrap().count(), 0, "protected asset staged into a public page");
    }
}

fn author_job_finished(app: &Sandbox) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if storage_get(app)["media-jobs-idle"] == true {
            return;
        }
        assert!(Instant::now() < deadline, "asynchronous author asset job never settled");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn assert_protected_author_asset(
    app: &Sandbox,
    id: &str,
    web: &Path,
    name: &str,
    path: &Path,
    initial: &Value,
    allow_async: bool,
) {
    let response = app.request(set_web_property(id, name, Some(path)));
    match response.body {
        ResponseBody::Err(body) => {
            assert_eq!(body.code, ErrorCode::Locked);
            assert!(!body.message.contains(path.to_string_lossy().as_ref()));
        }
        ResponseBody::Ok { data } => {
            assert!(allow_async, "direct protected asset must fail preflight");
            assert_eq!(data["copying"], true);
        }
    }
    author_job_finished(app);
    assert_eq!(web_property(app, id, name), *initial);
    public_chosen_empty(web);
}

#[test]
#[ignore = "native disposable public web/locked private media author-property guard, never plays website or desktop"]
fn public_author_assets_reject_managed_private_aliases_and_copy_only_explicit_external_sources() {
    use std::os::unix::fs::MetadataExt;

    let app = Sandbox::new("author-private-asset");
    let project = app.path().join("public-web-source");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("index.html"),
        b"<!doctype html><meta charset=utf-8><title>Synthetic fixture</title><p>Local only</p>",
    )
    .unwrap();
    fs::write(project.join("project.json"),br#"{"type":"web","file":"index.html","title":"Synthetic author fixture","general":{"properties":{"image":{"type":"file","text":"Image","value":""},"slides":{"type":"directory","text":"Slides","mode":"fetchall","value":""}}}}"#).unwrap();
    let private_input = app.write_png_named("private-secret.png");
    let external = app.write_png_named("explicit-external.png");
    app.launch_unlocked();
    let web_id = import(&app, &project, None);
    let web = path_from(&row(&app, &web_id));
    assert_eq!(row(&app, &web_id)["kind"], "web");
    let image = web_property(&app, &web_id, "image");
    let slides = web_property(&app, &web_id, "slides");
    let folder =
        app.ok(Request::FolderCreate { name: "Author fixture vault".into() })["id"].as_str().unwrap().to_owned();
    app.ok(Request::FolderLock { id: folder.clone(), locked: Some(true), hidden: None });
    assert_eq!(
        refused(
            &app,
            Request::LibraryAdd {
                paths: vec![private_input.to_string_lossy().into_owned()],
                folder: Some(folder.clone()),
            }
        ),
        ErrorCode::Locked
    );
    app.quit();
    app.launch_unlocked();
    let secret = import(&app, &private_input, Some(folder));
    let private = path_from(&row(&app, &secret));
    let inode = fs::metadata(&private).unwrap().ino();
    assert_protected_author_asset(&app, &web_id, &web, "image", &private, &image, false);
    app.quit();

    let alias = app.path().join("private-symlink.png");
    std::os::unix::fs::symlink(&private, &alias).unwrap();
    let hardlink = app.path().join("private-hardlink.png");
    fs::hard_link(&private, &hardlink).unwrap();
    let directory = app.path().join("external-slides");
    fs::create_dir(&directory).unwrap();
    let nested = directory.join("concealed-managed-link.png");
    fs::hard_link(&private, &nested).unwrap();
    fs::write(directory.join("ordinary.png"), support::PNG).unwrap();
    app.launch();
    assert_eq!(app.ok(Request::LibraryList)["items"].as_array().unwrap().len(), 1);
    for protected in [&private, &alias, &hardlink] {
        assert_protected_author_asset(&app, &web_id, &web, "image", protected, &image, false);
    }
    assert_protected_author_asset(&app, &web_id, &web, "slides", &directory, &slides, true);
    assert_eq!(fs::read(&private).unwrap(), support::PNG);
    assert_eq!(fs::metadata(&private).unwrap().ino(), inode);
    assert_eq!(fs::metadata(&nested).unwrap().ino(), inode);
    assert_eq!(fs::read(&private_input).unwrap(), support::PNG);

    app.ok(set_web_property(&web_id, "image", Some(&external)));
    author_job_finished(&app);
    let selected = web_property(&app, &web_id, "image");
    let relative = selected.as_str().expect("copied relative author value");
    assert!(relative.starts_with("livewall-files/"));
    let owned = web.join(relative);
    assert!(owned.canonicalize().unwrap().starts_with(web.canonicalize().unwrap()));
    assert_eq!(fs::read(&owned).unwrap(), support::PNG);
    assert_eq!(fs::read(&external).unwrap(), support::PNG);
    app.ok(set_web_property(&web_id, "image", None));
    assert_eq!(web_property(&app, &web_id, "image"), image);
    assert!(!owned.exists(), "clearing author property removes only its owned copied asset");
    assert_eq!(fs::read(&external).unwrap(), support::PNG);
    public_chosen_empty(&web);
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(web_property(&app, &web_id, "image"), image);
    assert_eq!(web_property(&app, &web_id, "slides"), slides);
    assert_eq!(fs::read(&external).unwrap(), support::PNG);
    assert_eq!(fs::read(&private).unwrap(), support::PNG);
    public_chosen_empty(&web);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable control parent alias retarget; no actual profile or desktop changes"]
fn control_parent_alias_retarget_cannot_redirect_running_writer_to_another_manifest() {
    let app = Sandbox::new("control-parent-alias");
    let a = app.path().join("original-parent");
    let b = app.path().join("unrelated-parent");
    let root_a = a.join("control");
    let root_b = b.join("control");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    // B is an unrelated synthetic directory, not an app-created profile.
    let other_manifest = root_b.join("library.json");
    let other_settings = root_b.join("settings.json");
    fs::write(&other_manifest, b"unrelated manifest must be untouched").unwrap();
    fs::write(&other_settings, b"unrelated settings must be untouched").unwrap();
    let alias = app.path().join("control-parent");
    std::os::unix::fs::symlink(&a, &alias).unwrap();
    let requested = alias.join("control");

    app.launch_control_alias(&requested);
    let source = app.write_png_named("alias-fixture.png");
    let id = import(&app, &source, None);
    let initial = row(&app, &id);
    let owned = path_from(&initial);
    assert!(owned.canonicalize().unwrap().starts_with(root_a.canonicalize().unwrap()));
    let initial_manifest = fs::read(root_a.join("library.json")).unwrap();
    let verify_unrelated = || {
        assert_eq!(fs::read(&other_manifest).unwrap(), b"unrelated manifest must be untouched");
        assert_eq!(fs::read(&other_settings).unwrap(), b"unrelated settings must be untouched");
        assert!(!root_b.join("owner.lock").exists());
        assert_eq!(fs::read_dir(&root_b).unwrap().count(), 2);
    };
    verify_unrelated();

    // Retarget only a temporary parent alias after acquisition. Even though a
    // fresh traversal of the lexical path now reaches B, the running writer
    // must use the originally locked canonical A for every save.
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&b, &alias).unwrap();
    assert_eq!(requested.canonicalize().unwrap(), root_b.canonicalize().unwrap());
    app.ok(Request::LibraryRename { id: id.clone(), title: "Still the original writer".into() });
    app.ok(Request::SettingsSet { patch: json!({"copy_added_files":false}) });
    let updated = fs::read(root_a.join("library.json")).unwrap();
    assert_ne!(updated, initial_manifest);
    let saved: Value = serde_json::from_slice(&updated).unwrap();
    assert_eq!(manifest_item(&saved, &id)["title"], "Still the original writer");
    let settings: Value = serde_json::from_slice(&fs::read(root_a.join("settings.json")).unwrap()).unwrap();
    assert_eq!(settings["copy_added_files"], false);
    assert_eq!(row(&app, &id)["path"], initial["path"]);
    assert_eq!(fs::read(&owned).unwrap(), support::PNG);
    assert_eq!(fs::read(&source).unwrap(), support::PNG);
    verify_unrelated();

    let other_socket = app.path().join("canonical-a-competing.sock");
    let (competing, _) = bounded_start_failure(&root_a, &other_socket, &app.path().join("canonical-a-competing.log"));
    assert!(!competing.success(), "canonical original control directory remains exclusively locked");
    assert!(send(&other_socket, Request::Status, Duration::from_millis(200)).is_none());
    assert_eq!(fs::read(root_a.join("library.json")).unwrap(), updated);
    verify_unrelated();
    inactive(&app);
    app.quit();
    verify_unrelated();

    // A genuine reopen through the original alias target reads the durable
    // original manifest and settings; no test writes to B on either startup.
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&a, &alias).unwrap();
    app.launch_control_alias(&requested);
    assert_eq!(row(&app, &id)["title"], "Still the original writer");
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], false);
    assert_eq!(fs::read(&owned).unwrap(), support::PNG);
    assert_eq!(fs::read(&source).unwrap(), support::PNG);
    verify_unrelated();
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable bulk move with an unknown member, including a private target; no wallpaper apply"]
fn a_bulk_move_takes_the_known_wallpapers_and_names_the_others() {
    let app = Sandbox::new("bulk-move-partial");
    app.prepare_no_playback_profile();
    app.launch();
    let source = app.write_png_named("move-fixture.png");
    let id = import(&app, &source, None);
    let owned = path_from(&row(&app, &id));
    let public = app.ok(Request::FolderCreate { name: "Public fixture".into() })["id"].as_str().unwrap().to_owned();
    let partial =
        |target: &str| Request::LibraryMove { ids: vec![id.clone(), "not-a-uuid".into()], folder: Some(target.into()) };
    let baseline = fs::read(manifest_file(&app)).unwrap();
    let unknown = Request::LibraryMove { ids: vec!["not-a-uuid".into()], folder: Some(public.clone()) };
    assert_eq!(app.ok(unknown), json!({ "moved": 0, "not-found": ["not-a-uuid"] }));
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), baseline);

    assert_eq!(app.ok(partial(&public)), json!({ "moved": 1, "not-found": ["not-a-uuid"] }));
    let moved = row(&app, &id);
    assert_eq!((&moved["folder"], path_from(&moved)), (&json!(public), owned.clone()));
    assert_eq!(fs::read(&owned).unwrap(), support::PNG);
    let private = app.ok(Request::FolderCreate { name: "Private fixture".into() })["id"].as_str().unwrap().to_owned();
    app.ok(Request::FolderLock { id: private.clone(), locked: Some(true), hidden: None });
    // The global app privacy latch deliberately relocks on new folder lock.
    let before = fs::read(manifest_file(&app)).unwrap();
    assert_eq!(refused(&app, partial(&private)), ErrorCode::Locked);
    assert_eq!(fs::read(manifest_file(&app)).unwrap(), before);
    assert_eq!(fs::read(&owned).unwrap(), support::PNG);
    // Reopen only this synthetic profile with the existing test-only unlock.
    app.quit();
    app.launch_unlocked();

    assert_eq!(app.ok(partial(&private)), json!({ "moved": 1, "not-found": ["not-a-uuid"] }));
    let hidden = row(&app, &id);
    assert_eq!(hidden["folder"], private);
    let vault = app.data_dir().join("private/Wallpapers").canonicalize().unwrap();
    assert!(path_from(&hidden).canonicalize().unwrap().starts_with(vault));
    assert_eq!(fs::read(path_from(&hidden)).unwrap(), support::PNG);
    assert!(!owned.exists(), "a private wallpaper left its file among the public ones");
    assert_eq!(fs::read(&source).unwrap(), support::PNG);
    inactive(&app);
    app.quit();
}
