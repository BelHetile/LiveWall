//! Native disposable-profile playlist IPC regressions. None of these tests
//! activates a playable playlist or assigns a wallpaper to the real desktop.
mod support;

use std::time::Duration;

use livewall::proto::{ApplyTarget, ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};
use support::{Sandbox, send};

const MISSING: &str = "11111111-1111-1111-1111-111111111111";

fn list(app: &Sandbox) -> Value {
    app.ok(Request::PlaylistList)
}

fn playlist(app: &Sandbox, id: &str) -> Value {
    list(app)["playlists"]
        .as_array()
        .expect("playlists")
        .iter()
        .find(|playlist| playlist["id"].as_str() == Some(id))
        .expect("playlist UUID")
        .clone()
}

fn rev(item: &Value) -> u64 {
    item["revision"].as_u64().expect("playlist revision")
}

// Keep the original v1 request shape here so the native regression also tests
// compatibility with clients that predate calendar modes and per-playlist options.
fn create_request(name: &str, items: Vec<String>, interval: u32) -> Request {
    let items = serde_json::to_value(items).unwrap();
    serde_json::from_value(json!({
        "cmd": "playlist-create", "name": name, "items": items,
        "interval-minutes": interval, "shuffle": false, "auto-rotate": true
    }))
    .unwrap()
}

fn create(app: &Sandbox, name: &str, items: Vec<String>) -> String {
    app.ok(create_request(name, items, 2))["id"].as_str().expect("created playlist UUID").to_owned()
}

fn rename(id: &str, name: &str, revision: u64) -> Request {
    serde_json::from_value(json!({
        "cmd": "playlist-update", "id": id, "name": name, "expected-revision": revision
    }))
    .unwrap()
}

fn refused(app: &Sandbox, request: Request) -> ErrorCode {
    let response = app.request(request);
    let ResponseBody::Err(body) = response.body else { panic!("unexpected successful playlist mutation") };
    body.code
}

fn import_pngs(app: &Sandbox, names: &[&str], folder: Option<String>) -> Vec<String> {
    let paths = names.iter().map(|name| app.write_png_named(name).to_string_lossy().into_owned()).collect();
    let result = app.ok(Request::LibraryAdd { paths, folder });
    assert_eq!(result["added"], names.len() as u64);
    result["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|report| report["id"].as_str().expect("imported UUID").to_owned())
        .collect()
}

fn assert_inactive(app: &Sandbox) {
    let status = app.ok(Request::Status);
    assert_eq!(status["current"], json!(null));
    assert_eq!(status["playing"], 0);
    assert_eq!(list(app)["assignments"], json!([]));
}

fn concurrent_revision_edit(app: &Sandbox, id: &str, revision: u64) {
    let socket = app.socket();
    let start = std::sync::Barrier::new(2);
    let replies = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            start.wait();
            send(&socket, rename(id, "Concurrent left", revision), Duration::from_secs(5)).unwrap()
        });
        let right = scope.spawn(|| {
            start.wait();
            send(&socket, rename(id, "Concurrent right", revision), Duration::from_secs(5)).unwrap()
        });
        [left.join().unwrap(), right.join().unwrap()]
    });
    let succeeds = replies.iter().filter(|reply| matches!(&reply.body, ResponseBody::Ok { .. })).count();
    assert_eq!(succeeds, 1, "same revision can only be committed once");
    assert_eq!(
        replies
            .iter()
            .filter(|reply| matches!(&reply.body, ResponseBody::Err(body) if body.code == ErrorCode::Invalid))
            .count(),
        1,
        "the losing revision must explicitly conflict"
    );
    let winner = playlist(app, id);
    assert!(matches!(winner["name"].as_str(), Some("Concurrent left" | "Concurrent right")));
    assert_eq!(rev(&winner), revision + 1);
}

#[test]
#[ignore = "launches the native app with isolated synthetic files; never activates a playlist"]
fn playlist_order_revision_and_member_deletion_survive_restart() {
    let app = Sandbox::new("playlist-crud");
    let data = app.data_dir();
    std::fs::create_dir_all(&data).unwrap();
    // Legacy profiles have no playlist field or playlist assignments.
    std::fs::write(data.join("library.json"), br#"{"v":1,"items":[],"folders":[],"placement":{}}"#).unwrap();
    std::fs::write(data.join("settings.json"), br#"{"auto_rotate":false,"rotate_minutes":27,"shuffle":true}"#).unwrap();
    app.launch();
    let settings = app.ok(Request::SettingsGet);
    assert_eq!(settings["auto_rotate"], false);
    assert_eq!(settings["rotate_minutes"], 27);
    assert_eq!(settings["shuffle"], true);
    assert_eq!(list(&app)["playlists"], json!([]));
    // Exercise invalid assignment only while no item exists, so even a regression
    // cannot select a real wallpaper.
    assert_eq!(
        refused(
            &app,
            Request::PlaylistAssign { playlist: Some(MISSING.into()), target: ApplyTarget::Default, everywhere: false }
        ),
        ErrorCode::NotFound
    );
    assert_inactive(&app);

    let ids = import_pngs(&app, &["first.png", "second.png", "third.png"], None);
    let id = create(&app, "  Weekend rotation  ", vec![ids[0].clone(), ids[1].clone(), ids[0].clone(), ids[2].clone()]);
    let initial = playlist(&app, &id);
    assert_eq!(initial["name"], "Weekend rotation");
    assert_eq!(initial["items"], json!(ids));
    assert_eq!(initial["interval_minutes"], 2);
    assert_eq!(initial["auto_rotate"], true);
    for invalid in [
        create_request("   ", ids.clone(), 2),
        create_request("Bad interval", ids.clone(), 0),
        create_request("Bad interval", ids.clone(), 1441),
        create_request("Missing item", vec![MISSING.into()], 2),
        create_request("Malformed item", vec!["not-a-uuid".into()], 2),
    ] {
        assert_eq!(refused(&app, invalid), ErrorCode::Invalid);
    }
    assert_eq!(list(&app)["playlists"].as_array().unwrap().len(), 1);
    let order = vec![ids[2].clone(), ids[0].clone(), ids[1].clone()];
    app.ok(serde_json::from_value(json!({
        "cmd": "playlist-update", "id": id, "name": "Night", "items": order,
        "interval-minutes": 5, "shuffle": true, "auto-rotate": false,
        "expected-revision": rev(&initial)
    }))
    .unwrap());
    let edited = playlist(&app, &id);
    assert_eq!(edited["items"], json!(order));
    assert_eq!(edited["interval_minutes"], 5);
    assert_eq!(edited["shuffle"], true);
    assert_eq!(edited["auto_rotate"], false);
    assert!(rev(&edited) > rev(&initial));
    assert_eq!(refused(&app, rename(&id, "Stale edit", rev(&initial))), ErrorCode::Invalid);
    assert_eq!(playlist(&app, &id), edited);
    concurrent_revision_edit(&app, &id, rev(&edited));
    let before_restart = playlist(&app, &id);
    assert_eq!(before_restart["items"], json!(order));
    assert_inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(playlist(&app, &id), before_restart);
    assert_eq!(app.ok(Request::SettingsGet)["rotate_minutes"], 27);
    assert_eq!(app.ok(Request::LibraryRemove { ids: vec![ids[1].clone()] })["removed"], 1);
    let pruned = playlist(&app, &id);
    assert_eq!(pruned["items"], json!([ids[2], ids[0]]));
    assert!(rev(&pruned) > rev(&before_restart));
    assert_eq!(
        refused(&app, Request::PlaylistDelete { id: id.clone(), expected_revision: Some(rev(&before_restart)) }),
        ErrorCode::Invalid
    );
    assert_eq!(playlist(&app, &id), pruned);
    assert_eq!(app.ok(Request::PlaylistDelete { id, expected_revision: Some(rev(&pruned)) })["deleted"], true);
    assert_eq!(list(&app)["playlists"], json!([]));
    assert_eq!(app.ok(Request::LibraryList)["items"].as_array().unwrap().len(), 2);
    assert!(app.path().join("second.png").is_file(), "original imported synthetic source must be retained");
    assert_inactive(&app);
    app.quit();
}

#[test]
#[ignore = "launches the isolated app and test-only internal privacy unlock; no playlist activation"]
fn mixed_private_playlist_is_redacted_and_cannot_be_edited_while_locked() {
    let app = Sandbox::new("playlist-private");
    app.launch();
    let public = import_pngs(&app, &["public.png"], None).remove(0);
    let folder =
        app.ok(Request::FolderCreate { name: "Disposable private folder".into() })["id"].as_str().unwrap().to_owned();
    app.ok(Request::FolderLock { id: folder.clone(), locked: Some(true), hidden: None });
    app.quit();

    app.launch_unlocked();
    let private = import_pngs(&app, &["private.png"], Some(folder)).remove(0);
    let mixed = create(&app, "Private mixed fixture", vec![public.clone(), private.clone()]);
    let visible = create(&app, "Public fixture", vec![public.clone()]);
    let original = playlist(&app, &mixed);
    assert_eq!(original["items"], json!([public, private]));
    assert_eq!(list(&app)["playlists"].as_array().unwrap().len(), 2);
    assert_inactive(&app);
    app.quit();

    app.launch(); // startup locked, no real Touch ID or screen lock.
    let public_only = list(&app);
    assert_eq!(public_only["playlists"].as_array().unwrap().len(), 1);
    assert_eq!(public_only["playlists"][0]["id"], visible);
    let text = public_only.to_string();
    assert!(!text.contains(&mixed) && !text.contains(&private) && !text.contains("Private mixed fixture"));
    assert_eq!(refused(&app, rename(&mixed, "Must not change hidden list", rev(&original))), ErrorCode::Locked);
    assert_eq!(
        refused(&app, Request::PlaylistDelete { id: mixed.clone(), expected_revision: Some(rev(&original)) }),
        ErrorCode::Locked
    );
    assert_eq!(refused(&app, create_request("Hidden member", vec![private], 2)), ErrorCode::Locked);
    assert_eq!(list(&app), public_only);
    assert_inactive(&app);
    app.quit();

    app.launch_unlocked();
    assert_eq!(playlist(&app, &mixed), original);
    assert_eq!(list(&app)["playlists"].as_array().unwrap().len(), 2);
    assert_inactive(&app);
    app.quit();
}
