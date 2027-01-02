mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use livewall::proto::{ErrorCode, MAX_LINE, Request, ResponseBody};

use support::{Guard, POLL, RESTORE_TIMEOUT, Sandbox, TAKEOVER_TIMEOUT, await_pictures, current_pictures};

const MISSING: &str = "11111111-1111-1111-1111-111111111111";

#[test]
fn ipc_end_to_end() {
    if std::env::var("LW_E2E").as_deref() != Ok("1") {
        println!("e2e_ipc: skipped (set LW_E2E=1 to run)");
        return;
    }
    let guard = Guard::capture();
    every_verb();
    settle(&guard);
    wallpaper_transitions();
    settle(&guard);
    a_scene_plays();
    settle(&guard);
    second_instance_exits();
    stale_socket_recovers();
    settle(&guard);
    quit_removes_socket_and_restores();
    settle(&guard);
    concurrent_clients();
    oversize_line_rejected();
    settle(&guard);
    drop(guard);
    println!("e2e_ipc: ok");
}

/// Runs only read-only IPC checks in fresh empty-library profiles. No wallpaper
/// assignment, login-item mutation, injected hotkeys, Steam account or forced kill.
#[test]
#[ignore = "launches the native app; use a disposable profile with no other LiveWall running"]
fn ipc_empty_library_server_lifecycle() {
    second_instance_exits();
    concurrent_clients();
    oversize_line_rejected();
}

/// An invalid destination must be rejected before starting a Workshop job.
/// Use an empty library and a no-op stand-in for the Steam helper so a
/// regression cannot launch the machine's installed `DepotDownloader`.
#[test]
#[ignore = "launches the native app; use a disposable profile with no other LiveWall running"]
fn ipc_workshop_rejects_nonpublic_destinations_before_downloading() {
    let sandbox = Sandbox::new("workshop-preflight");
    sandbox.prepare_no_playback_profile();
    let tools = sandbox.data_dir().join("Tools");
    std::fs::create_dir_all(&tools).expect("tools directory");
    let helper = tools.join("DepotDownloader");
    std::fs::write(&helper, "#!/bin/sh\nexit 93\n").expect("fake helper");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).expect("helper permissions");
    sandbox.launch();
    let make_folder = |name: &str| {
        sandbox.ok(Request::FolderCreate { name: name.into() })["id"].as_str().expect("folder id").to_owned()
    };
    let rejected = |folder: String, expected: ErrorCode| {
        let response = sandbox.request(Request::WorkshopDownload {
            item: "3263183365".into(),
            consent: false,
            again: false,
            folder: Some(folder),
        });
        let ResponseBody::Err(body) = response.body else { panic!("Workshop request was not rejected") };
        assert_eq!(body.code, expected);
    };
    rejected(MISSING.into(), ErrorCode::NotFound);
    let deleted = make_folder("Disposable deleted destination");
    sandbox.ok(Request::FolderDelete { id: deleted.clone() });
    rejected(deleted, ErrorCode::NotFound);
    let private = make_folder("Disposable private destination");
    sandbox.ok(Request::FolderLock { id: private.clone(), locked: Some(true), hidden: None });
    rejected(private, ErrorCode::Locked);
    assert_eq!(sandbox.ok(Request::Downloads), serde_json::json!([]));
    assert_eq!(sandbox.ok(Request::LibraryList)["items"], serde_json::json!([]));
    sandbox.quit();
}

/// Import a synthetic image into an empty, test-only unlocked private folder.
/// No wallpaper is assigned, and the original source must stay unchanged.
#[test]
#[ignore = "launches the native app; use a disposable profile with no other LiveWall running"]
fn ipc_library_import_to_private_folder_never_uses_public_storage() {
    let sandbox = Sandbox::new("private-import");
    let source = sandbox.write_png_named("disposable.png");
    let original = std::fs::read(&source).expect("source");
    sandbox.launch();
    let folder = sandbox.ok(Request::FolderCreate { name: "Disposable vault".into() })["id"]
        .as_str()
        .expect("folder id")
        .to_owned();
    sandbox.ok(Request::FolderLock { id: folder.clone(), locked: Some(true), hidden: None });
    let import =
        || Request::LibraryAdd { paths: vec![source.to_string_lossy().into_owned()], folder: Some(folder.clone()) };
    let ResponseBody::Err(body) = sandbox.request(import()).body else { panic!("locked destination accepted") };
    assert_eq!(body.code, ErrorCode::Locked);
    sandbox.quit();

    sandbox.launch_unlocked();
    let report = sandbox.ok(import());
    assert_eq!(report["added"], 1);
    let id = report["results"][0]["id"].as_str().expect("imported id");
    let items = sandbox.ok(Request::LibraryList);
    let item = &items["items"][0];
    assert_eq!(item["id"], id);
    assert_eq!(item["folder"], folder);
    let private = sandbox.data_dir().join("private");
    let wallpaper = Path::new(item["path"].as_str().expect("item path"));
    assert!(wallpaper.is_file());
    assert!(wallpaper.canonicalize().unwrap().starts_with(private.join("Wallpapers").canonicalize().unwrap()));
    assert!(private.join("Thumbs").join(format!("{id}.jpg")).is_file());
    for name in ["Wallpapers", "Thumbs"] {
        assert_eq!(
            std::fs::read_dir(sandbox.data_dir().join(name)).unwrap().count(),
            0,
            "public {name} has a private asset"
        );
    }
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let managed_bytes = std::fs::read(wallpaper).unwrap();
    let thumb = private.join("Thumbs").join(format!("{id}.jpg"));
    let thumb_bytes = std::fs::read(&thumb).unwrap();
    let alias = sandbox.path().join("managed-private-alias.png");
    std::os::unix::fs::symlink(wallpaper, &alias).unwrap();
    let hardlink = sandbox.path().join("managed-private-hardlink.png");
    std::fs::hard_link(wallpaper, &hardlink).unwrap();
    let refuse_managed = || {
        for path in [wallpaper, alias.as_path(), hardlink.as_path()] {
            let request = Request::LibraryAdd { paths: vec![path.to_string_lossy().into_owned()], folder: None };
            let ResponseBody::Err(body) = sandbox.request(request).body else {
                panic!("managed source was copied into public storage")
            };
            assert_eq!(body.code, ErrorCode::Locked);
            assert!(
                !body.message.contains(id)
                    && !body.message.contains("disposable.png")
                    && !body.message.contains(path.to_string_lossy().as_ref()),
                "rejection disclosed managed asset"
            );
        }
        for name in ["Wallpapers", "Thumbs"] {
            assert_eq!(std::fs::read_dir(sandbox.data_dir().join(name)).unwrap().count(), 0);
        }
        assert_eq!(std::fs::read(wallpaper).unwrap(), managed_bytes);
        assert_eq!(std::fs::read(&thumb).unwrap(), thumb_bytes);
    };
    // A managed-source path is not a new external import, even while unlocked.
    refuse_managed();
    sandbox.quit();
    sandbox.launch();
    assert_eq!(sandbox.ok(Request::LibraryList)["items"], serde_json::json!([]));
    refuse_managed();
    assert_eq!(sandbox.ok(Request::LibraryList)["items"], serde_json::json!([]));
    // The independently owned external original remains eligible for an
    // explicit duplicate import, with a different managed UUID.
    let external_hardlink = sandbox.path().join("external-original-hardlink.png");
    std::fs::hard_link(&source, &external_hardlink).unwrap();
    let duplicate =
        sandbox.ok(Request::LibraryAdd { paths: vec![external_hardlink.to_string_lossy().into_owned()], folder: None });
    assert_eq!(duplicate["added"], 1);
    let public_id = duplicate["results"][0]["id"].as_str().unwrap();
    assert_ne!(public_id, id);
    sandbox.ok(Request::LibraryRemove { ids: vec![public_id.into()] });
    assert_eq!(std::fs::read(&source).unwrap(), original);
    assert_eq!(std::fs::read(&external_hardlink).unwrap(), original);
    refuse_managed();
    sandbox.quit();
}

/// Exercise actual public-folder IDs and persistence with only a synthetic image
/// in a disposable profile. Never assign a wallpaper or change a global setting.
#[test]
#[ignore = "launches the native app; use a disposable profile with no other LiveWall running"]
fn ipc_public_folder_identity_and_members_survive_restart() {
    use serde_json::{Value, json};

    let sandbox = Sandbox::new("folder-identity");
    let source = sandbox.write_png_named("disposable-folders.png");
    let source_bytes = std::fs::read(&source).unwrap();
    sandbox.launch();
    let folder = || {
        sandbox.ok(Request::FolderCreate { name: "Duplicate name".into() })["id"]
            .as_str()
            .expect("folder UUID")
            .to_owned()
    };
    let first = folder();
    let second = folder();
    assert_ne!(first, second, "display names must not determine folder identity");
    sandbox.ok(Request::FolderRename { id: second.clone(), name: "Вторая папка".into() });
    let imported = sandbox
        .ok(Request::LibraryAdd { paths: vec![source.to_string_lossy().into_owned()], folder: Some(first.clone()) });
    assert_eq!(imported["added"], 1);
    let id = imported["results"][0]["id"].as_str().expect("item UUID").to_owned();
    sandbox.ok(Request::LibraryRename { id: id.clone(), title: "Kept item".into() });
    let list = sandbox.ok(Request::LibraryList);
    let stored_path = PathBuf::from(list["items"][0]["path"].as_str().expect("stored media"));
    let stored_bytes = std::fs::read(&stored_path).unwrap();
    let disk = || -> Value {
        serde_json::from_slice(&std::fs::read(sandbox.data_dir().join("library.json")).unwrap()).unwrap()
    };
    let placement = disk()["placement"].clone();
    assert_eq!(list["items"][0]["folder"], first);
    let partial = sandbox
        .ok(Request::LibraryMove { ids: vec![id.clone(), MISSING.into(), id.clone()], folder: Some(second.clone()) });
    assert_eq!(partial, json!({ "moved": 1, "not-found": [MISSING] }));
    assert_eq!(sandbox.ok(Request::LibraryList)["items"][0]["folder"], second);
    assert_eq!(sandbox.ok(Request::LibraryMove { ids: vec![id.clone()], folder: Some(second.clone()) })["moved"], 0);
    let invalid = sandbox.request(Request::LibraryMove { ids: vec![id.clone()], folder: Some(MISSING.into()) });
    assert!(matches!(invalid.body, ResponseBody::Err(body) if body.code == ErrorCode::NotFound));
    let before_restart = sandbox.ok(Request::LibraryList);
    let check_moved = |list: &Value| {
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(list["items"][0]["id"], id);
        assert_eq!(list["items"][0]["title"], "Kept item");
        assert_eq!(list["items"][0]["folder"], second);
        let folders = list["folders"].as_array().unwrap();
        assert_eq!(folders.len(), 2);
        assert!(folders.iter().any(|folder| folder["id"] == first && folder["name"] == "Duplicate name"));
        assert!(folders.iter().any(|folder| folder["id"] == second && folder["name"] == "Вторая папка"));
    };
    check_moved(&before_restart);
    sandbox.quit();
    assert_eq!(disk()["placement"], placement);
    sandbox.launch();
    check_moved(&sandbox.ok(Request::LibraryList));
    assert_eq!(sandbox.ok(Request::FolderDelete { id: second.clone() })["moved"], 1);
    let again = sandbox.request(Request::FolderDelete { id: second.clone() });
    assert!(matches!(again.body, ResponseBody::Err(body) if body.code == ErrorCode::NotFound));
    let check_unfiled = |list: &Value| {
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(list["items"][0]["id"], id);
        assert!(list["items"][0]["folder"].is_null());
        assert_eq!(list["folders"].as_array().unwrap().len(), 1);
        assert_eq!(list["folders"][0]["id"], first);
    };
    check_unfiled(&sandbox.ok(Request::LibraryList));
    sandbox.quit();
    assert_eq!(disk()["placement"], placement);
    sandbox.launch();
    check_unfiled(&sandbox.ok(Request::LibraryList));
    assert_eq!(sandbox.ok(Request::Status)["current"], json!(null));
    sandbox.quit();
    assert_eq!(std::fs::read(&stored_path).unwrap(), stored_bytes);
    assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
}

fn wallpaper_transitions() {
    println!("e2e_ipc: wallpaper change transitions");
    let sandbox = Sandbox::new("transition");
    sandbox.launch();
    let socket = sandbox.socket();
    let first = sandbox.write_png_named("a.png").to_string_lossy().into_owned();
    let second = sandbox.write_png_named("b.png").to_string_lossy().into_owned();

    let added = ok_json(&socket, &["library", "add", &first]);
    let a_id = added["data"]["results"][0]["id"].as_str().expect("item id").to_string();
    let added = ok_json(&socket, &["library", "add", &second]);
    let b_id = added["data"]["results"][0]["id"].as_str().expect("item id").to_string();
    assert_ne!(a_id, b_id, "library deduplicated distinct files: {added}");

    ok_json(&socket, &["apply", "--item", &a_id, "--target", "default", "--transition", "fade", "--duration", "0.3"]);
    let current = ok_json(&socket, &["current"]);
    assert_eq!(current["data"]["item"], serde_json::json!(a_id), "apply+a transition: {current}");

    let kinds = [
        "simple", "fade", "left", "right", "top", "bottom", "wipe", "wave", "grow", "center", "any", "outer", "random",
        "none",
    ];
    for kind in kinds {
        // Every change comes while the last one still goes on.
        for id in [&b_id, &a_id] {
            ok_json(
                &socket,
                &["apply", "--item", id, "--target", "default", "--transition", kind, "--duration", "0.5"],
            );
            let report = ok_json(&socket, &["windows"]);
            let windows = report["data"]["windows"].as_array().expect("windows");
            let shown = windows.iter().all(|window| window["item"] == id.as_str() && window["ready"] == true);
            assert!(!windows.is_empty() && shown, "{kind} did not bring {id}: {report}");
        }
    }

    ok_json(
        &socket,
        &[
            "apply",
            "--item",
            &b_id,
            "--target",
            "default",
            "--transition",
            "wave",
            "--duration",
            "0.2",
            "--angle",
            "30",
            "--wave",
            "30x40",
            "--bezier",
            "0.1,0.2,0.3,0.4",
        ],
    );
    ok_json(
        &socket,
        &[
            "apply",
            "--item",
            &a_id,
            "--target",
            "default",
            "--transition",
            "grow",
            "--duration",
            "0.2",
            "--pos",
            "top-right",
            "--invert-y",
        ],
    );
    ok_json(
        &socket,
        &[
            "apply",
            "--item",
            &b_id,
            "--target",
            "default",
            "--transition",
            "grow",
            "--duration",
            "0.2",
            "--pos",
            "100,200",
        ],
    );
    ok_json(&socket, &["next", "--transition", "fade", "--duration", "0.1"]);
    ok_json(&socket, &["previous", "--transition", "wipe"]);
    ok_json(&socket, &["random", "--transition", "grow", "--duration", "0.1"]);

    ok_json(&socket, &["apply", "--item", &a_id, "--target", "default", "--transition", "wipe", "--duration", "3"]);
    ok_json(&socket, &["apply", "--item", &b_id, "--target", "default", "--transition", "fade", "--duration", "0.1"]);
    await_single_node(&socket, &b_id);

    ok_json(&socket, &["settings", "set", r#"{"transition":{"kind":"wipe","angle":90.0}}"#]);
    let settings = ok_json(&socket, &["settings", "get"]);
    assert_eq!(settings["data"]["transition"]["kind"], serde_json::json!("wipe"), "transition stored: {settings}");
    assert_eq!(settings["data"]["transition"]["angle"], serde_json::json!(90.0), "transition angle: {settings}");
    let windows = ok_json(&socket, &["windows"]);
    assert!(windows["data"]["nodes"].as_array().is_some(), "windows report: {windows}");

    let usage = lwctl_run(&socket, &["apply", "--item", &a_id, "--transition", "wipe", "--pos", "nowhere"]);
    assert_eq!(usage.status.code(), Some(64), "invalid --pos should be a usage error");

    ok_json(&socket, &["quit"]);
    sandbox.reap();
}

fn a_scene_plays() {
    println!("e2e_ipc: a scene plays and takes its settings");
    let sandbox = Sandbox::new("scene");
    let folder = sandbox.path().join("Plain");
    let engine = sandbox.path().join("engine/assets");
    let scene = r#"{"general":{"clearcolor":{"user":"tint","value":"1 0.5 0"},
        "orthogonalprojection":{"width":1280,"height":720}},"objects":[]}"#;
    let project = r#"{"type":"scene","file":"scene.json","title":"Plain","general":{"properties":{
        "tint":{"type":"color","text":"Tint","value":"1 0.5 0"}}}}"#;
    for (path, content) in [
        (folder.join("scene.json"), scene),
        (folder.join("project.json"), project),
        (engine.join("shaders/common.h"), ""),
        (engine.join("materials/util/white.tex"), ""),
    ] {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, content).expect("write");
    }
    sandbox.launch();
    let socket = sandbox.socket();
    err(&socket, &["workshop", "files", "--folder", &folder.to_string_lossy()]);
    ok_json(&socket, &["workshop", "files", "--folder", &sandbox.path().join("engine").to_string_lossy()]);
    let added = ok_json(&socket, &["library", "add", &folder.to_string_lossy()]);
    let id = added["data"]["results"][0]["id"].as_str().expect("item id").to_string();
    let list = ok_json(&socket, &["library", "list"]);
    assert_eq!(list["data"]["items"][0]["kind"], serde_json::json!("scene"), "kind: {list}");
    ok_json(&socket, &["apply", "--item", &id, "--target", "default"]);

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let windows = ok_json(&socket, &["windows"]);
        let shown = windows["data"]["windows"].as_array().cloned().unwrap_or_default();
        if !shown.is_empty() && shown.iter().all(|window| window["ready"] == serde_json::json!(true)) {
            break;
        }
        assert!(Instant::now() < deadline, "the scene drew nothing: {windows}");
        std::thread::sleep(POLL);
    }
    let settings = ok_json(&socket, &["properties", &id]);
    assert_eq!(settings["data"][0]["name"], serde_json::json!("tint"), "settings of the scene: {settings}");
    ok_json(&socket, &["set-property", &id, "tint", "0 0 1"]);
    let settings = ok_json(&socket, &["properties", &id]);
    assert_eq!(settings["data"][0]["value"], serde_json::json!("0 0 1"), "changed setting: {settings}");
    ok_json(&socket, &["set-property", &id, "tint"]);
    err(&socket, &["set-property", &id, "missing", "1"]);
    ok_json(&socket, &["quit"]);
    sandbox.reap();
}

fn await_single_node(socket: &Path, item: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let windows = ok_json(socket, &["windows"]);
        let nodes = windows["data"]["nodes"].as_array().cloned().unwrap_or_default();
        if nodes.len() == 1 && nodes[0]["item"].as_str() == Some(item) {
            return;
        }
        assert!(Instant::now() < deadline, "nodes did not settle on {item}: {windows}");
        std::thread::sleep(POLL);
    }
}

fn every_verb() {
    println!("e2e_ipc: every request verb through lwctl");
    let sandbox = Sandbox::new("verbs");
    sandbox.launch();
    let socket = sandbox.socket();
    let png = sandbox.write_png();
    let png = png.to_string_lossy().into_owned();

    let absent = sandbox.path().join("not-present.png").to_string_lossy().into_owned();
    let added = ok_json(&socket, &["library", "add", &png, &absent]);
    assert_eq!(added["data"]["skipped"], 1);
    assert_eq!(added["data"]["results"][1]["path"], absent);
    assert!(added["data"]["results"][1]["reason"].as_str().is_some_and(|reason| !reason.is_empty()));
    assert_eq!(added["data"]["added"], serde_json::json!(1), "library add: {added}");
    let id = added["data"]["results"][0]["id"].as_str().expect("item id").to_string();

    let simple: &[&[&str]] = &[
        &["pause"],
        &["resume"],
        &["toggle-pause"],
        &["mute"],
        &["unmute"],
        &["next"],
        &["previous"],
        &["random"],
        &["status"],
        &["current"],
        &["spaces"],
        &["windows"],
        &["desktop"],
        &["rules"],
        &["menu"],
        &["tools"],
        &["downloads"],
        &["library", "list"],
        &["settings", "get"],
        &["hotkeys", "get"],
        &["login-item", "get"],
    ];
    for args in simple {
        ok_json(&socket, args);
    }

    ok_json(&socket, &["library", "rename", &id, "--title", "AC/DC"]);
    ok_json(&socket, &["library", "move", &id]);
    ok_json(&socket, &["library", "remove", MISSING]);
    err(&socket, &["apply", "--item", &id, "--target", "space", "--target-id", "ghost"]);
    ok_json(&socket, &["set-geometry", &id, "--mode", "custom", "--x", "0.1", "--y", "0.2", "--zoom", "2"]);
    ok_json(&socket, &["set-item", &id, "--volume", "0.5", "--speed", "1.5", "--muted", "false", "--still-time", "12"]);
    ok_json(&socket, &["settings", "set", "{}"]);
    ok_json(&socket, &["hotkeys", "set", "random"]);
    ok_json(&socket, &["probe", "/nonexistent.png"]);
    ok_json(&socket, &["optimize-cancel", MISSING]);
    ok_json(&socket, &["download-cancel", MISSING]);
    ok_json(&socket, &["workshop", "sign-out"]);

    err(&socket, &["library", "rename", MISSING, "--title", "x"]);
    err(&socket, &["set-item", MISSING, "--volume", "0.5"]);
    err(&socket, &["set-geometry", MISSING, "--mode", "fill"]);
    err(&socket, &["optimize", MISSING]);
    err(&socket, &["optimize-status", MISSING]);
    err(&socket, &["download-status", MISSING]);
    err(&socket, &["tools-install", "ffmpeg"]);
    err(&socket, &["download", "ftp://example.invalid/x", "--no-wait"]);
    err(&socket, &["settings", "set", r#"{"volume":"loud"}"#]);
    err(&socket, &["properties", &id]);
    err(&socket, &["set-property", MISSING, "speed", "2"]);
    err(&socket, &["workshop", "download", "not a link", "--no-wait"]);

    let folder = ok_json(&socket, &["folder", "create", "F"]);
    let folder_id = folder["data"]["id"].as_str().expect("folder id").to_string();
    ok_json(&socket, &["folder", "rename", &folder_id, "G"]);
    let partial = ok_json(&socket, &["library", "move", MISSING, &id, "--folder", &folder_id]);
    assert_eq!(partial["data"]["moved"], 1);
    assert_eq!(partial["data"]["not-found"], serde_json::json!([MISSING]));
    let moved = ok_json(&socket, &["library", "list"]);
    assert_eq!(moved["data"]["items"][0]["folder"], serde_json::json!(folder_id), "move into folder: {moved}");
    ok_json(&socket, &["folder", "delete", &folder_id]);
    let after = ok_json(&socket, &["library", "list"]);
    assert_eq!(after["data"]["items"].as_array().map(Vec::len), Some(1), "folder delete dropped an item: {after}");
    assert!(after["data"]["items"][0]["folder"].is_null(), "item not moved to root: {after}");
    assert_eq!(after["data"]["folders"].as_array().map(Vec::len), Some(0), "folder not deleted: {after}");
    err(&socket, &["folder", "rename", MISSING, "G"]);
    err(&socket, &["folder", "delete", MISSING]);
    err(&socket, &["library", "move", &id, "--folder", MISSING]);

    // macOS has to know a shortcut too, so it has a command of its own.
    err(&socket, &["settings", "set", r#"{"hotkeys":{"random":{"key":"x","modifiers":["control"]}}}"#]);
    ok_json(&socket, &["hotkeys", "set", "random", "ctrl+opt+shift+f16"]);
    let patched = ok_json(&socket, &["settings", "get"]);
    assert_eq!(patched["data"]["hotkeys"]["random"]["key"], serde_json::json!("f16"), "shortcut not saved: {patched}");
    assert!(patched["data"]["hotkeys"]["next"].is_object(), "sibling hotkey clobbered: {patched}");
    ok_json(&socket, &["hotkeys", "set", "random"]);
    let patched = ok_json(&socket, &["settings", "get"]);
    assert!(patched["data"]["hotkeys"]["random"].is_null(), "shortcut not removed: {patched}");
    ok_json(&socket, &["settings", "set", r#"{"tools":{"install_consent":true}}"#]);
    let patched = ok_json(&socket, &["settings", "get"]);
    assert_eq!(patched["data"]["tools"]["install_consent"], serde_json::json!(true), "nested merge: {patched}");
    assert_eq!(patched["data"]["rotate_minutes"], serde_json::json!(30), "unrelated field clobbered: {patched}");

    rotations_icons_and_shortcuts(&sandbox, &socket, &id);

    let login = lwctl_run(&socket, &["login-item", "set", "false"]);
    assert!(matches!(login.status.code(), Some(0 | 1)), "login-item set exit: {:?}", login.status.code());

    ok_json(&socket, &["quit"]);
    sandbox.reap();
}

fn rotations_icons_and_shortcuts(sandbox: &Sandbox, socket: &Path, id: &str) {
    let rotated = ok_json(socket, &["rotate", id]);
    assert!(
        rotated["data"]["path"]
            .as_str()
            .is_some_and(|path| Path::new(path).extension().is_some_and(|extension| extension == "png")),
        "rotate: {rotated}"
    );
    ok_json(socket, &["rotate", id, "--turns", "3"]);
    err(socket, &["rotate", MISSING]);

    let iconic = ok_json(socket, &["folder", "create", "Icons"]);
    let iconic = iconic["data"]["id"].as_str().expect("folder id").to_string();
    ok_json(socket, &["folder", "icon", &iconic, "symbol:star.fill"]);
    let listed = ok_json(socket, &["library", "list"]);
    assert_eq!(listed["data"]["folders"][0]["icon"], serde_json::json!("symbol:star.fill"), "folder icon: {listed}");
    err(socket, &["folder", "icon", &iconic, "image:../escape.png"]);
    err(socket, &["folder", "icon", &iconic, "image:missing.png"]);
    err(socket, &["folder", "icon", MISSING, "symbol:star.fill"]);
    ok_json(socket, &["folder", "icon", &iconic]);

    let second = sandbox.write_png_named("second.png").to_string_lossy().into_owned();
    let other = ok_json(socket, &["library", "add", &second]);
    let other = other["data"]["results"][0]["id"].as_str().expect("item id").to_string();
    let bound = ok_json(socket, &["item-hotkey", id, "ctrl+opt+shift+f17", "--scope", "both"]);
    assert_eq!(bound["data"]["scope"], serde_json::json!("both"), "item hotkey: {bound}");
    let moved = ok_json(socket, &["item-hotkey", &other, "ctrl+opt+shift+f17"]);
    assert!(moved["data"]["moved"].is_string(), "the combination moves to the new wallpaper: {moved}");
    let listed = ok_json(socket, &["library", "list"]);
    let hotkey_of = |item: &str| {
        let items = listed["data"]["items"].as_array().cloned().unwrap_or_default();
        return items
            .into_iter()
            .find(|entry| entry["id"] == serde_json::json!(item))
            .map(|entry| entry["hotkey"].clone());
    };
    assert_eq!(hotkey_of(id), Some(serde_json::Value::Null), "old owner cleared: {listed}");
    assert!(hotkey_of(&other).is_some_and(|hotkey| hotkey.is_object()), "new owner bound: {listed}");
    err(socket, &["hotkeys", "set", "next", "ctrl+opt+shift+f17"]);
    err(socket, &["item-hotkey", id, "ctrl+opt+cmd+right"]);
    err(socket, &["item-hotkey", MISSING, "ctrl+opt+shift+f18"]);
    ok_json(socket, &["item-hotkey", &other]);

    ok_json(socket, &["settings", "set", r#"{"privacy":{"hide_desktop":true}}"#]);
    let patched = ok_json(socket, &["settings", "get"]);
    assert_eq!(patched["data"]["privacy"]["hide_desktop"], serde_json::json!(true), "privacy patch: {patched}");
}

fn second_instance_exits() {
    println!("e2e_ipc: second instance exits already running");
    let sandbox = Sandbox::new("second");
    sandbox.launch();
    let out = Command::new(env!("CARGO_BIN_EXE_LiveWall"))
        .env("LIVEWALL_DATA_DIR", sandbox.data_dir())
        .env("LIVEWALL_SOCKET", sandbox.socket())
        .stdin(Stdio::null())
        .output()
        .expect("second launch");
    assert_eq!(out.status.code(), Some(0), "second instance exit: {:?}", out.status.code());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("already running"), "second instance said: {text:?}");
    ok_json(&sandbox.socket(), &["quit"]);
    sandbox.reap();
}

fn stale_socket_recovers() {
    println!("e2e_ipc: stale socket after kill -9 is recovered");
    let sandbox = Sandbox::new("stale");
    sandbox.launch();
    sandbox.kill9();
    assert!(sandbox.socket().exists(), "socket did not survive SIGKILL");

    sandbox.launch();
    ok_json(&sandbox.socket(), &["status"]);
    ok_json(&sandbox.socket(), &["quit"]);
    sandbox.reap();
}

fn quit_removes_socket_and_restores() {
    println!("e2e_ipc: quit removes the socket and restores the desktop picture");
    let sandbox = Sandbox::new("quit");
    let socket = sandbox.socket();
    let png = sandbox.write_png();
    let png = png.to_string_lossy().into_owned();
    let original = current_pictures();
    sandbox.launch();

    let added = ok_json(&socket, &["library", "add", &png]);
    let id = added["data"]["results"][0]["id"].as_str().expect("item id").to_string();
    ok_json(&socket, &["apply", "--item", &id, "--target", "default"]);
    await_taken(&socket);
    assert!(sandbox.socket().exists(), "socket missing before quit");

    ok_json(&socket, &["quit"]);
    sandbox.reap();
    assert!(!sandbox.socket().exists(), "quit left the socket behind");
    await_pictures(&original, RESTORE_TIMEOUT);
    assert_eq!(current_pictures(), original, "desktop picture was not restored after quit");
}

fn concurrent_clients() {
    println!("e2e_ipc: 20 concurrent lwctl clients");
    let sandbox = Sandbox::new("concurrent");
    sandbox.launch();
    let socket = sandbox.socket();
    let mut clients = Vec::new();
    for _ in 0..20 {
        let client = Command::new(lwctl())
            .args(["--json", "status"])
            .env("LIVEWALL_SOCKET", &socket)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("lwctl");
        clients.push(client);
    }
    for client in clients {
        let out = client.wait_with_output().expect("wait");
        assert_eq!(out.status.code(), Some(0), "concurrent status failed: {}", String::from_utf8_lossy(&out.stderr));
        let value = parse(&out.stdout);
        assert_eq!(value["status"], serde_json::json!("ok"), "concurrent status body: {value}");
    }
    ok_json(&socket, &["quit"]);
    sandbox.reap();
}

fn oversize_line_rejected() {
    println!("e2e_ipc: oversize line is rejected without killing the server");
    let sandbox = Sandbox::new("oversize");
    sandbox.launch();
    let mut stream = UnixStream::connect(sandbox.socket()).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut payload = vec![b'a'; MAX_LINE + 4096];
    payload.push(b'\n');
    let _ = stream.write_all(&payload);
    let _ = stream.flush();
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let _ = reader.read_until(b'\n', &mut line);
    if !line.is_empty() {
        let value = parse(&line);
        assert_eq!(value["status"], serde_json::json!("err"), "oversize was not rejected: {value}");
    }
    ok_json(&sandbox.socket(), &["status"]);
    ok_json(&sandbox.socket(), &["quit"]);
    sandbox.reap();
}

fn lwctl() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    return PATH.get_or_init(|| {
        let livewall = PathBuf::from(env!("CARGO_BIN_EXE_LiveWall"));
        let candidate = livewall.parent().expect("binary directory").join("lwctl");
        if !candidate.exists() {
            let status = Command::new(env!("CARGO")).args(["build", "-p", "lwctl"]).status();
            assert!(status.is_ok_and(|status| status.success()), "cannot build lwctl");
        }
        assert!(candidate.exists(), "lwctl not found at {}", candidate.display());
        return candidate;
    });
}

fn lwctl_run(socket: &Path, args: &[&str]) -> Output {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    return Command::new(lwctl()).args(&full).env("LIVEWALL_SOCKET", socket).output().expect("lwctl");
}

fn ok_json(socket: &Path, args: &[&str]) -> serde_json::Value {
    let out = lwctl_run(socket, args);
    assert_eq!(out.status.code(), Some(0), "lwctl {args:?} exit {:?}: {}", out.status.code(), stderr(&out));
    let value = parse(&out.stdout);
    assert_eq!(value["v"], serde_json::json!(1), "lwctl {args:?} protocol version: {value}");
    assert_eq!(value["status"], serde_json::json!("ok"), "lwctl {args:?} status: {value}");
    return value;
}

fn err(socket: &Path, args: &[&str]) {
    let out = lwctl_run(socket, args);
    assert_eq!(out.status.code(), Some(1), "lwctl {args:?} expected exit 1, got {:?}", out.status.code());
    assert!(stderr(&out).contains("lwctl:"), "lwctl {args:?} stderr: {}", stderr(&out));
}

fn stderr(output: &Output) -> String {
    return String::from_utf8_lossy(&output.stderr).into_owned();
}

fn parse(bytes: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    return serde_json::from_str(text).unwrap_or_else(|error| panic!("invalid response {text:?}: {error}"));
}

fn await_taken(socket: &Path) {
    let deadline = Instant::now() + TAKEOVER_TIMEOUT;
    loop {
        let current = ok_json(socket, &["current"]);
        if let Some(item) = current["data"]["item"].as_str()
            && current["data"]["ready"] == true
            && ok_json(socket, &["windows"])["data"]["windows"].as_array().is_some_and(|windows| {
                windows.iter().any(|w| w["item"] == item && w["active"] == true && w["ready"] == true)
            })
        {
            return;
        }
        assert!(Instant::now() < deadline, "desktop takeover did not complete");
        std::thread::sleep(POLL);
    }
}

fn settle(guard: &Guard) {
    await_pictures(&guard.pictures, RESTORE_TIMEOUT);
    assert_eq!(current_pictures(), guard.pictures, "desktop picture did not settle back to the original");
}
