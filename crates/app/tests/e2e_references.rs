//! Actual opt-in IPC regressions for external-reference ownership/identity.
//! Temporary generated media only; no wallpaper is set on any desktop.
mod support;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use livewall::proto::{ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};
use support::Sandbox;

#[derive(Debug, PartialEq, Eq)]
struct SourceSnapshot {
    bytes: Vec<u8>,
    device: u64,
    inode: u64,
    mode: u32,
    modified: (i64, i64),
}

fn snapshot(path: &Path) -> SourceSnapshot {
    let metadata = fs::symlink_metadata(path).unwrap();
    assert!(metadata.is_file(), "fixture is not a regular file");
    SourceSnapshot {
        bytes: fs::read(path).unwrap(),
        device: metadata.dev(),
        inode: metadata.ino(),
        mode: metadata.mode(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
    }
}

fn import(app: &Sandbox, path: &Path, folder: Option<String>) -> String {
    let report = app.ok(Request::LibraryAdd { paths: vec![path.to_string_lossy().into_owned()], folder });
    assert_eq!(report["added"], 1, "fixture import: {report}");
    report["results"][0]["id"].as_str().unwrap().to_owned()
}

fn set_copy(app: &Sandbox, enabled: bool) {
    app.ok(Request::SettingsSet { patch: json!({"copy_added_files":enabled}) });
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], enabled);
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

fn disk_item(app: &Sandbox, id: &str) -> Value {
    manifest(app)["items"].as_array().unwrap().iter().find(|entry| entry["id"] == id).expect("persisted item").clone()
}

fn manifest(app: &Sandbox) -> Value {
    serde_json::from_slice(&fs::read(app.data_dir().join("library.json")).unwrap()).unwrap()
}

fn refused(app: &Sandbox, request: Request) -> ErrorCode {
    let ResponseBody::Err(body) = app.request(request).body else { panic!("unexpected successful mutation") };
    body.code
}

fn folder(app: &Sandbox, name: &str) -> String {
    app.ok(Request::FolderCreate { name: name.into() })["id"].as_str().unwrap().to_owned()
}

fn lock_folder(id: &str) -> Request {
    Request::FolderLock { id: id.into(), locked: Some(true), hidden: None }
}

fn move_items(ids: &[String], folder: &str) -> Request {
    Request::LibraryMove { ids: ids.to_vec(), folder: Some(folder.into()) }
}

fn inactive(app: &Sandbox) {
    let state = app.ok(Request::Status);
    assert_eq!(state["current"], json!(null));
    assert_eq!(state["playing"], 0);
}

fn assert_reference(row: &Value, path: &Path) {
    assert_eq!(row["storage"]["kind"], "external-reference");
    assert_eq!(row["path"].as_str().unwrap(), path.canonicalize().unwrap().to_str().unwrap());
    assert_eq!(row["availability"], "available");
    assert_eq!(row["effective-playable"], true);
}

fn no_public_managed_media(app: &Sandbox) {
    assert_eq!(fs::read_dir(app.data_dir().join("Wallpapers")).unwrap().count(), 0);
}

#[test]
#[ignore = "native isolated reference files, no wallpaper apply, optimizer or OS lock action"]
fn external_source_import_remove_and_privacy_refusals_preserve_file_identity_and_bytes() {
    let app = Sandbox::new("reference-original");
    app.launch_unlocked();
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], true);
    set_copy(&app, false);
    let source = app.write_png_named("external-original.png");
    let original = snapshot(&source);
    let first = import(&app, &source, None);
    let duplicate = import(&app, &source, None);
    assert_ne!(first, duplicate);
    assert_reference(&row(&app, &first), &source);
    assert_reference(&row(&app, &duplicate), &source);
    no_public_managed_media(&app);
    app.ok(Request::LibraryRename { id: first.clone(), title: "New title only".into() });
    assert_eq!(row(&app, &first)["title"], "New title only");
    assert_eq!(snapshot(&source), original);
    let before = manifest(&app);
    for invalid in [Request::Rotate { id: first.clone(), turns: 1 }, Request::Optimize { id: first.clone() }] {
        assert_eq!(refused(&app, invalid), ErrorCode::Invalid);
        assert_eq!(manifest(&app), before);
        assert_eq!(snapshot(&source), original);
    }
    let public = folder(&app, "Reference and managed fixture");
    app.ok(move_items(&[first.clone(), duplicate.clone()], &public));
    set_copy(&app, true);
    let managed_input = app.write_png_named("managed-input.png");
    let managed_original = snapshot(&managed_input);
    let managed = import(&app, &managed_input, Some(public.clone()));
    let managed_path = PathBuf::from(row(&app, &managed)["path"].as_str().unwrap());
    assert!(managed_path.is_file());
    assert_ne!(managed_path, managed_input.canonicalize().unwrap());
    assert_reference(&row(&app, &first), &source);
    let before_lock = manifest(&app);
    assert_eq!(refused(&app, lock_folder(&public)), ErrorCode::Invalid);
    assert_eq!(manifest(&app), before_lock, "folder lock must not partially move the managed member");
    let vault = folder(&app, "Private fixture");
    app.ok(lock_folder(&vault));
    let before_move = manifest(&app);
    // A brand new lock intentionally seals the app, before the ownership test.
    assert_eq!(refused(&app, move_items(&[managed.clone(), first.clone()], &vault)), ErrorCode::Locked);
    assert_eq!(manifest(&app), before_move);
    app.quit();
    app.launch_unlocked();
    assert_eq!(refused(&app, move_items(&[managed.clone(), first.clone()], &vault)), ErrorCode::Invalid);
    assert_eq!(manifest(&app), before_move, "mixed move must be refused atomically");
    assert_eq!(row(&app, &managed)["path"], managed_path.to_str().unwrap());
    set_copy(&app, false);
    let denied = Request::LibraryAdd { paths: vec![source.to_string_lossy().into_owned()], folder: Some(vault) };
    assert_eq!(refused(&app, denied), ErrorCode::Invalid);
    assert_eq!(snapshot(&source), original);
    assert_eq!(snapshot(&managed_input), managed_original);
    assert_eq!(app.ok(Request::LibraryRemove { ids: vec![first.clone()] })["removed"], 1);
    assert_reference(&row(&app, &duplicate), &source);
    assert_eq!(snapshot(&source), original);
    assert_eq!(app.ok(Request::LibraryRemove { ids: vec![duplicate] })["removed"], 1);
    assert_eq!(snapshot(&source), original);
    assert_eq!(fs::read(&managed_path).unwrap(), support::PNG);
    inactive(&app);
    app.quit();

    app.launch_unlocked();
    assert_eq!(app.ok(Request::LibraryList)["items"].as_array().unwrap().len(), 1);
    assert_eq!(row(&app, &managed)["path"], managed_path.to_str().unwrap());
    assert_eq!(snapshot(&source), original);
    assert_eq!(snapshot(&managed_input), managed_original);
    inactive(&app);
    app.quit();
}

fn assert_unavailable(app: &Sandbox, id: &str, initial: &Value, playlist: &str) {
    // Source verification is deliberately asynchronous. Unknown is safe
    // while the first bounded check runs; incorrectly reauthorizing a replaced
    // source as Available is an immediate failure, not a condition to retry.
    let deadline = Instant::now() + Duration::from_secs(8);
    let visible = loop {
        let item = row(app, id);
        if item["availability"] != "unknown" {
            break item;
        }
        assert_eq!(item["effective-playable"], false);
        assert!(Instant::now() < deadline, "reference verification never completed");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(visible["availability"], "unavailable");
    assert_eq!(visible["effective-playable"], false);
    assert_eq!(visible["id"], id);
    assert_eq!(visible["title"], initial["title"]);
    assert_eq!(visible["path"], initial["path"]);
    let durable = disk_item(app, id);
    assert!(durable.get("availability").is_none(), "runtime availability must not be persisted");
    assert_eq!(durable["playable"], true, "intrinsic codec verdict remains durable");
    assert_eq!(durable["storage"], initial["storage"], "identity may not be silently adopted");
    let list = app.ok(Request::PlaylistList);
    let list = list["playlists"].as_array().unwrap().iter().find(|row| row["id"] == playlist).unwrap();
    assert_eq!(list["items"], json!([id]), "missing source must not prune membership");
    inactive(app);
}

fn make_managed(id: &str, consent: bool) -> Request {
    Request::LibraryMakeManaged { id: id.into(), consent }
}

fn relink(id: &str, path: &Path) -> Request {
    Request::LibraryRelink { id: id.into(), path: path.to_string_lossy().into_owned() }
}

#[test]
#[ignore = "native isolated synthetic missing/replaced external source + explicit relink/copy, no actual desktop"]
fn replaced_reference_requires_explicit_relink_and_make_copy_preserves_uuid_membership_and_sources() {
    let app = Sandbox::new("reference-relink");
    app.launch_unlocked();
    set_copy(&app, false);
    let source = app.write_png_named("identity.png");
    let original = snapshot(&source);
    let id = import(&app, &source, None);
    let initial = row(&app, &id);
    assert_reference(&initial, &source);
    let list = app
        .ok(serde_json::from_value(json!({"cmd":"playlist-create","name":"Reference sequence","items":[id]})).unwrap());
    let playlist = list["id"].as_str().unwrap().to_owned();
    inactive(&app);
    app.quit();

    // Deliberately simulate a missing external fixture, not a user file.
    let preserved = app.path().join("preserved-original.png");
    fs::rename(&source, &preserved).unwrap();
    assert_eq!(snapshot(&preserved), original);
    app.launch_unlocked();
    assert_unavailable(&app, &id, &initial, &playlist);
    assert!(matches!(refused(&app, make_managed(&id, true)), ErrorCode::Invalid | ErrorCode::Media));
    assert!(matches!(refused(&app, relink(&id, &source)), ErrorCode::Invalid | ErrorCode::Media));
    no_public_managed_media(&app);
    app.quit();

    // Identical bytes at the same path but a different inode must not be
    // silently accepted as the old authorized source.
    fs::copy(&preserved, &source).unwrap();
    let replacement = snapshot(&source);
    assert_ne!(replacement.inode, original.inode);
    assert_eq!(replacement.bytes, original.bytes);
    app.launch_unlocked();
    assert_unavailable(&app, &id, &initial, &playlist);
    assert!(matches!(refused(&app, make_managed(&id, true)), ErrorCode::Invalid | ErrorCode::Media));
    let wrong = app.path().join("wrong-kind.gif");
    // Minimal 1×1 GIF89a fixture.
    fs::write(&wrong,b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x00\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;").unwrap();
    assert_eq!(refused(&app, relink(&id, &wrong)), ErrorCode::Invalid);
    assert_unavailable(&app, &id, &initial, &playlist);
    app.ok(relink(&id, &source));
    let relinked = row(&app, &id);
    assert_reference(&relinked, &source);
    assert_eq!(relinked["id"], initial["id"]);
    assert_eq!(relinked["title"], initial["title"]);
    assert_ne!(relinked["storage"]["fingerprint"]["identity"], initial["storage"]["fingerprint"]["identity"]);
    assert_eq!(snapshot(&source), replacement);
    assert_eq!(snapshot(&preserved), original);
    assert_eq!(refused(&app, make_managed(&id, false)), ErrorCode::ConsentRequired);
    no_public_managed_media(&app);
    app.ok(make_managed(&id, true));
    let copied = row(&app, &id);
    assert_eq!(copied["storage"]["kind"], "managed");
    assert_eq!(copied["title"], initial["title"]);
    let copied_path = PathBuf::from(copied["path"].as_str().unwrap());
    assert!(copied_path.canonicalize().unwrap().starts_with(app.data_dir().join("Wallpapers").canonicalize().unwrap()));
    assert_eq!(fs::read(&copied_path).unwrap(), replacement.bytes);
    assert_eq!(app.ok(Request::SettingsGet)["copy_added_files"], false);
    assert_eq!(snapshot(&source), replacement);
    let list = app.ok(Request::PlaylistList);
    assert_eq!(list["playlists"][0]["id"], playlist);
    assert_eq!(list["playlists"][0]["items"], json!([id]));
    let vault = folder(&app, "Copied fixture vault");
    app.ok(lock_folder(&vault));
    assert_eq!(refused(&app, move_items(std::slice::from_ref(&id), &vault)), ErrorCode::Locked);
    app.quit();
    app.launch_unlocked();
    app.ok(move_items(std::slice::from_ref(&id), &vault));
    let private = PathBuf::from(row(&app, &id)["path"].as_str().unwrap());
    assert!(
        private.canonicalize().unwrap().starts_with(app.data_dir().join("private/Wallpapers").canonicalize().unwrap())
    );
    assert_eq!(fs::read(&private).unwrap(), replacement.bytes);
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(app.ok(Request::LibraryList)["items"], json!([]));
    assert_eq!(app.ok(Request::PlaylistList)["playlists"], json!([]));
    assert_eq!(snapshot(&source), replacement);
    app.quit();

    app.launch_unlocked();
    assert_eq!(row(&app, &id)["storage"]["kind"], "managed");
    assert_eq!(row(&app, &id)["path"], private.to_str().unwrap());
    assert_eq!(app.ok(Request::LibraryRemove { ids: vec![id] })["removed"], 1);
    assert!(!private.exists(), "managed copy removal should remove only owned copy");
    assert_eq!(snapshot(&source), replacement);
    assert_eq!(snapshot(&preserved), original);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable same-inode reference missing/return/content edit, explicit IPC verification only"]
fn same_inode_reference_reappears_and_reprobes_content_without_changing_uuid_or_membership() {
    const TEXT: [u8; 35] = [
        0x00, 0x00, 0x00, 0x17, 0x74, 0x45, 0x58, 0x74, 0x43, 0x6f, 0x6d, 0x6d, 0x65, 0x6e, 0x74, 0x00, 0x73, 0x61,
        0x6d, 0x65, 0x20, 0x69, 0x6e, 0x6f, 0x64, 0x65, 0x20, 0x65, 0x64, 0x69, 0x74, 0xbf, 0x3c, 0xa0, 0x78,
    ];

    let app = Sandbox::new("reference-same-inode");
    app.launch();
    set_copy(&app, false);
    let source = app.write_png_named("same-inode.png");
    let original = snapshot(&source);
    let id = import(&app, &source, None);
    app.ok(Request::LibraryRename { id: id.clone(), title: "Keep this title".into() });
    let initial = row(&app, &id);
    let created = app
        .ok(serde_json::from_value(json!({"cmd":"playlist-create","name":"One source fixture","items":[id]})).unwrap());
    let playlist = created["id"].as_str().unwrap();
    let lists = app.ok(Request::PlaylistList);
    assert_reference(&initial, &source);
    no_public_managed_media(&app);
    inactive(&app);

    // Loss and reappearance of the exact old inode (not a copied replacement)
    // is an availability transition, never a request to change identity.
    let moved = app.path().join("temporarily-missing.png");
    fs::rename(&source, &moved).unwrap();
    assert_eq!(snapshot(&moved), original);
    assert_unavailable(&app, &id, &initial, playlist);
    fs::rename(&moved, &source).unwrap();
    let restored = row(&app, &id);
    assert_reference(&restored, &source);
    assert_eq!(restored["storage"], initial["storage"]);
    assert_eq!(disk_item(&app, &id)["storage"], initial["storage"]);
    assert_eq!(app.ok(Request::PlaylistList), lists);
    assert_eq!(snapshot(&source), original);

    // A valid, CRC-checked PNG tEXt chunk changes file size in place before
    // IEND, while preserving image data, file type and native inode. Source
    // bytes are written by this synthetic test alone, never by LiveWall.
    let end = original.bytes.len() - 12;
    let mut changed_bytes = original.bytes[..end].to_vec();
    changed_bytes.extend_from_slice(&TEXT);
    changed_bytes.extend_from_slice(&original.bytes[end..]);
    fs::write(&source, &changed_bytes).unwrap();
    let changed = snapshot(&source);
    assert_eq!(changed.inode, original.inode);
    assert_eq!(changed.device, original.device);
    assert_eq!(changed.bytes, changed_bytes);
    let deadline = Instant::now() + Duration::from_secs(8);
    let refreshed = loop {
        let visible = row(&app, &id);
        assert_eq!(visible["storage"]["fingerprint"]["identity"], initial["storage"]["fingerprint"]["identity"]);
        if visible["availability"] == "available" {
            assert_ne!(
                visible["storage"]["fingerprint"], initial["storage"]["fingerprint"],
                "the modified source must not be considered available with a stale accepted fingerprint"
            );
            break visible;
        }
        assert_eq!(visible["effective-playable"], false);
        assert!(Instant::now() < deadline, "same-inode reprobe never completed");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_reference(&refreshed, &source);
    assert_eq!(refreshed["id"], id);
    assert_eq!(refreshed["title"], "Keep this title");
    assert_eq!(refreshed["storage"]["fingerprint"]["size"], u64::try_from(changed.bytes.len()).unwrap());
    assert_eq!(disk_item(&app, &id)["storage"], refreshed["storage"]);
    assert_eq!(app.ok(Request::PlaylistList), lists);
    assert_eq!(snapshot(&source), changed);
    no_public_managed_media(&app);
    inactive(&app);
    app.quit();

    app.launch();
    let reopened = row(&app, &id);
    assert_reference(&reopened, &source);
    assert_eq!(reopened["storage"], refreshed["storage"]);
    assert_eq!(reopened["title"], refreshed["title"]);
    assert_eq!(app.ok(Request::PlaylistList), lists);
    assert_eq!(snapshot(&source), changed);
    no_public_managed_media(&app);
    inactive(&app);
    app.quit();
}
