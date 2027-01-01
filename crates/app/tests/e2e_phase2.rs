//! Native IPC/persistence checks for calendar playlists and settings. These
//! opt-in tests never assign a playable wallpaper, fire a hotkey, request
//! system clock changes, or perform a production updater/account action.
mod support;

use livewall::proto::{ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};
use support::Sandbox;

const MISSING: &str = "11111111-1111-1111-1111-111111111111";
const SLOT_A: &str = "00000000-0000-0000-0000-000000000001";
const SLOT_B: &str = "00000000-0000-0000-0000-000000000002";

fn request(value: Value) -> Request {
    serde_json::from_value(value).expect("well-formed request")
}

fn refused(app: &Sandbox, request: Request) -> ErrorCode {
    let ResponseBody::Err(body) = app.request(request).body else { panic!("unexpected success") };
    body.code
}

fn item_ids(app: &Sandbox, names: &[&str], folder: Option<String>) -> Vec<String> {
    let paths = names.iter().map(|name| app.write_png_named(name).to_string_lossy().into_owned()).collect();
    let result = app.ok(Request::LibraryAdd { paths, folder });
    assert_eq!(result["added"], names.len() as u64);
    result["results"].as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap().to_owned()).collect()
}

fn find(app: &Sandbox, id: &str) -> Value {
    let rows = app.ok(Request::PlaylistList);
    rows["playlists"].as_array().unwrap().iter().find(|row| row["id"] == id).expect("visible playlist").clone()
}

fn durable(row: &Value) -> Value {
    // A runtime projection may also include today's current/next slot or
    // countdown. Compare only the full persisted playlist model here.
    let mut result = serde_json::Map::new();
    for key in [
        "id",
        "name",
        "items",
        "interval_minutes",
        "shuffle",
        "auto_rotate",
        "revision",
        "schedule",
        "wait_video_end",
        "change_while_paused",
        "start_first",
        "transition",
        "hotkey",
    ] {
        result.insert(key.into(), row[key].clone());
    }
    Value::Object(result)
}

fn revision(row: &Value) -> u64 {
    row["revision"].as_u64().unwrap()
}

fn create(app: &Sandbox, name: &str, items: &[String], schedule: &Value) -> String {
    app.ok(request(json!({
        "cmd": "playlist-create", "name": name, "items": items, "schedule": schedule,
        "interval-minutes": 11, "shuffle": true, "auto-rotate": false,
        "wait-video-end": true, "change-while-paused": true, "start-first": true,
        "transition": {"kind":"fade","duration":0.4}
    })))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn update(id: &str, rev: u64, fields: Value) -> Request {
    let Value::Object(mut object) = fields else { panic!("playlist update fields must be an object") };
    assert!(object.insert("cmd".into(), json!("playlist-update")).is_none());
    assert!(object.insert("id".into(), json!(id)).is_none());
    assert!(object.insert("expected-revision".into(), json!(rev)).is_none());
    request(Value::Object(object))
}

fn daily(entries: &[(&str, u16, &str)]) -> Value {
    json!({"kind":"daily","slots":entries.iter().map(|(slot, minute, item)|
        json!({"id":slot,"start-minute":minute,"item":item})).collect::<Vec<_>>()})
}

fn inactive(app: &Sandbox) {
    let status = app.ok(Request::Status);
    assert_eq!(status["current"], json!(null));
    assert_eq!(status["playing"], 0);
    assert_eq!(app.ok(Request::PlaylistList)["assignments"], json!([]));
}

fn assert_options(row: &Value) {
    for flag in ["wait_video_end", "change_while_paused", "start_first", "shuffle"] {
        assert_eq!(row[flag], true, "lost {flag}");
    }
    assert_eq!(row["auto_rotate"], false);
    assert_eq!(row["interval_minutes"], 11);
    assert_eq!(row["transition"]["kind"], "fade");
    assert_eq!(row["transition"]["duration"], 0.4);
}

#[test]
#[ignore = "native disposable profile; no playlist activation or real wallpaper apply"]
fn daily_schedule_rejects_invalid_edits_and_repairs_removed_members_across_restart() {
    let app = Sandbox::new("phase2-daily");
    app.launch();
    let ids = item_ids(&app, &["day.png", "night.png", "unscheduled.png"], None);
    let valid = daily(&[(SLOT_A, 0, &ids[0]), (SLOT_B, 1080, &ids[1])]);
    let id = create(&app, "Daily fixture", &ids, &valid);
    let initial = durable(&find(&app, &id));
    assert_eq!(initial["schedule"], valid);
    assert_options(&initial);
    for invalid in [
        daily(&[(SLOT_A, 1, &ids[0])]),
        daily(&[(SLOT_A, 0, &ids[0]), (SLOT_B, 0, &ids[1])]),
        daily(&[(SLOT_A, 0, &ids[0]), (SLOT_A, 1080, &ids[1])]),
        daily(&[(SLOT_A, 0, &ids[0]), (SLOT_B, 1440, &ids[1])]),
        daily(&[(SLOT_A, 0, MISSING)]),
        daily(&[("invalid-slot-id", 0, &ids[0])]),
        daily(&[("00000000-0000-0000-0000-000000000000", 0, &ids[0])]),
    ] {
        assert_eq!(refused(&app, update(&id, revision(&initial), json!({"schedule":invalid}))), ErrorCode::Invalid);
        assert_eq!(durable(&find(&app, &id)), initial, "rejected edit must not change any field");
    }
    let revised = daily(&[(SLOT_A, 0, &ids[0]), (SLOT_B, 720, &ids[1])]);
    app.ok(update(&id, revision(&initial), json!({"schedule":revised})));
    let edited = durable(&find(&app, &id));
    assert_eq!(edited["schedule"], revised);
    assert!(revision(&edited) > revision(&initial));
    assert_eq!(refused(&app, update(&id, revision(&initial), json!({"name":"stale revision"}))), ErrorCode::Invalid);
    assert_eq!(durable(&find(&app, &id)), edited);
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(durable(&find(&app, &id)), edited);
    app.ok(Request::LibraryRemove { ids: vec![ids[0].clone()] });
    let repaired = durable(&find(&app, &id));
    assert_eq!(
        repaired["schedule"],
        daily(&[(SLOT_B, 0, &ids[1])]),
        "first surviving slot keeps its UUID and covers midnight"
    );
    assert_eq!(repaired["items"], json!([ids[1], ids[2]]));
    assert!(revision(&repaired) > revision(&edited));
    app.ok(Request::LibraryRemove { ids: vec![ids[1].clone()] });
    let empty = durable(&find(&app, &id));
    assert_eq!(empty["schedule"], daily(&[]), "an empty daily schedule is not replaced with timer fallback");
    assert_eq!(empty["items"], json!([ids[2]]), "an unrelated unscheduled member remains in the list");
    assert_options(&empty);
    assert!(revision(&empty) > revision(&repaired));
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(durable(&find(&app, &id)), empty);
    inactive(&app);
    assert!(app.path().join("day.png").is_file() && app.path().join("night.png").is_file());
    app.quit();
}

#[test]
#[ignore = "native disposable profile; only verifies hotkey collision without binding or triggering a new shortcut"]
fn weekly_manual_timer_options_and_explicit_clear_survive_restart() {
    let app = Sandbox::new("phase2-weekly");
    app.launch();
    let ids = item_ids(&app, &["monday.png", "weekend.png"], None);
    let weekly = json!({"kind":"weekly","days":[ids[0],null,null,null,null,ids[1],ids[1]]});
    let id = create(&app, "Weekly fixture", &ids, &weekly);
    let first = durable(&find(&app, &id));
    assert_eq!(first["schedule"], weekly);
    assert_options(&first);
    let global_lock = app.ok(Request::SettingsGet)["hotkeys"]["lock"].clone();
    assert!(global_lock.is_object(), "default global lock combination exists");
    let invalid_week = json!({"kind":"weekly","days":[MISSING,null,null,null,null,null,null]});
    for invalid in [
        json!({"schedule":invalid_week}),
        json!({"hotkey":global_lock}),
        json!({"transition":{"kind":"fade"},"clear-transition":true}),
        json!({"hotkey":global_lock,"clear-hotkey":true}),
    ] {
        assert_eq!(refused(&app, update(&id, revision(&first), invalid)), ErrorCode::Invalid);
        assert_eq!(durable(&find(&app, &id)), first);
    }
    assert_eq!(app.ok(Request::SettingsGet)["hotkeys"]["lock"], global_lock, "collision did not steal global shortcut");
    app.ok(Request::LibraryRemove { ids: vec![ids[1].clone()] });
    let pruned = durable(&find(&app, &id));
    assert_eq!(pruned["schedule"], json!({"kind":"weekly","days":[ids[0],null,null,null,null,null,null]}));
    app.ok(update(&id, revision(&pruned), json!({"schedule":{"kind":"manual"}})));
    let manual = durable(&find(&app, &id));
    assert_eq!(manual["schedule"], json!({"kind":"manual"}));
    assert_options(&manual);
    app.ok(update(
        &id,
        revision(&manual),
        json!({"schedule":{"kind":"timer"},"clear-transition":true,"clear-hotkey":true,"wait-video-end":false}),
    ));
    let timer = durable(&find(&app, &id));
    assert_eq!(timer["schedule"], json!({"kind":"timer"}));
    assert_eq!(timer["transition"], json!(null));
    assert_eq!(timer["hotkey"], json!(null));
    assert_eq!(timer["wait_video_end"], false);
    assert_eq!(timer["change_while_paused"], true);
    assert_eq!(timer["start_first"], true);
    assert_eq!(timer["interval_minutes"], 11);
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(durable(&find(&app, &id)), timer);
    assert_eq!(app.ok(Request::SettingsGet)["hotkeys"]["lock"], global_lock);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native isolated profile; generated private fixture only, internal test unlock, no Touch ID or desktop action"]
fn private_calendar_projection_and_stale_mutations_do_not_disclose_slot_or_member_metadata() {
    let app = Sandbox::new("phase2-private-calendar");
    app.launch();
    let public = item_ids(&app, &["public.png"], None).remove(0);
    let folder =
        app.ok(Request::FolderCreate { name: "Private calendar source".into() })["id"].as_str().unwrap().to_owned();
    app.ok(Request::FolderLock { id: folder.clone(), locked: Some(true), hidden: None });
    app.quit();

    app.launch_unlocked();
    let private = item_ids(&app, &["private.png"], Some(folder)).remove(0);
    let schedule = daily(&[(SLOT_A, 0, &public), (SLOT_B, 720, &private)]);
    let id = create(&app, "Private daily calendar", &[public.clone(), private.clone()], &schedule);
    let before = durable(&find(&app, &id));
    inactive(&app);
    app.quit();

    app.launch();
    let projection = app.ok(Request::PlaylistList);
    assert_eq!(projection["playlists"], json!([]));
    let text = projection.to_string();
    for hidden in [&id, &private, SLOT_B, "Private daily calendar"] {
        assert!(!text.contains(hidden), "locked schedule disclosed metadata");
    }
    let edit = update(&id, revision(&before), json!({"schedule":{"kind":"timer"}}));
    assert_eq!(refused(&app, edit), ErrorCode::Locked);
    let create_hidden = request(json!({"cmd":"playlist-create","name":"Hidden attempt",
        "items":[public,private],"schedule":schedule}));
    assert_eq!(refused(&app, create_hidden), ErrorCode::Locked);
    assert_eq!(app.ok(Request::PlaylistList), projection);
    inactive(&app);
    app.quit();

    app.launch_unlocked();
    assert_eq!(durable(&find(&app, &id)), before);
    inactive(&app);
    app.quit();
}

#[test]
#[ignore = "native disposable profile; no wallpaper, login item, global time or actual application pause settings are changed"]
fn settings_rule_tint_and_workshop_preferences_are_atomic_and_persist_across_locale_restart() {
    use std::os::unix::fs::OpenOptionsExt;

    let app = Sandbox::new("phase2-settings");
    std::fs::create_dir_all(app.data_dir()).unwrap();
    // This is a new disposable legacy profile, not an unknown missing library.
    let mut manifest = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(app.data_dir().join("library.json"))
        .unwrap();
    std::io::Write::write_all(&mut manifest, br#"{"v":1,"items":[],"folders":[],"placement":{}}"#).unwrap();
    drop(manifest);
    std::fs::write(app.data_dir().join("settings.json"), br#"{"appearance":{"wallpaper_tint":"theme"},"volume":0.5}"#)
        .unwrap();
    app.launch();
    let original = app.ok(Request::SettingsGet);
    assert_eq!(original["pause_when_low_power"], true);
    assert_eq!(original["workshop_show_mature_results"], false);
    assert_eq!(original["appearance"]["tint_window"], true);
    assert_eq!(original["appearance"]["wallpaper_tint"], "theme");
    let rules = json!([{"bundle_id":"io.github.livewall.qa.nonexistent.running","scope":"running"},
                      {"bundle_id":"io.github.livewall.qa.nonexistent.frontmost","scope":"frontmost"}]);
    app.ok(Request::SettingsSet {
        patch: json!({"language":"en","pause_when_low_power":false,
       "workshop_show_mature_results":true,"appearance":{"tint_window":false},"app_rules":rules}),
    });
    let patched = app.ok(Request::SettingsGet);
    let mut expected = original.clone();
    expected["language"] = json!("en");
    expected["pause_when_low_power"] = json!(false);
    expected["workshop_show_mature_results"] = json!(true);
    expected["appearance"]["tint_window"] = json!(false);
    expected["app_rules"] = rules;
    assert_eq!(patched, expected);
    for invalid in [
        json!({"volume":0.25,"pause_when_low_power":"false"}),
        json!({"appearance":{"tint_window":42},"workshop_show_mature_results":false}),
        json!({"app_rules":[{"bundle_id":"io.github.livewall.qa.nonexistent","scope":"unknown"}],"language":"ru"}),
        json!({"workshop_show_mature_results":[],"volume":0.75}),
    ] {
        assert_eq!(refused(&app, Request::SettingsSet { patch: invalid }), ErrorCode::Invalid);
        assert_eq!(app.ok(Request::SettingsGet), patched, "invalid mixed patch was not atomic");
    }
    app.ok(Request::SettingsSet { patch: json!({"language":"ru"}) });
    expected["language"] = json!("ru");
    let menu = app.ok(Request::Menu);
    assert!(
        menu["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["title"] == "Проверить обновления…" && entry["enabled"] == false)
    );
    assert_eq!(app.ok(Request::SettingsGet), expected);
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(app.ok(Request::SettingsGet), expected);
    app.ok(Request::SettingsSet {
        patch: json!({"pause_when_low_power":true,"workshop_show_mature_results":false,
        "appearance":{"tint_window":true},"app_rules":[]}),
    });
    let restored = app.ok(Request::SettingsGet);
    expected["pause_when_low_power"] = json!(true);
    expected["workshop_show_mature_results"] = json!(false);
    expected["appearance"]["tint_window"] = json!(true);
    expected["app_rules"] = json!([]);
    assert_eq!(restored, expected);
    assert_eq!(restored["appearance"]["wallpaper_tint"], "theme");
    inactive(&app);
    app.quit();
}

fn rename_item(id: &str, title: &str) -> Request {
    Request::LibraryRename { id: id.into(), title: title.into() }
}

fn item(app: &Sandbox, id: &str) -> Value {
    app.ok(Request::LibraryList)["items"].as_array().unwrap().iter().find(|entry| entry["id"] == id).unwrap().clone()
}

#[test]
#[ignore = "native isolated generated files; privacy lock is test profile only; no real desktop mutations"]
fn library_rename_uses_stable_uuid_and_never_renames_or_deletes_user_source_files() {
    let app = Sandbox::new("phase2-library-rename");
    app.launch_unlocked();
    let ids = item_ids(&app, &["one.png", "two.png"], None);
    let original = item(&app, &ids[0]);
    let other = item(&app, &ids[1]);
    let name = "  Одинаковое название 🖼  ";
    app.ok(rename_item(&ids[0], name));
    app.ok(rename_item(&ids[1], name));
    assert_eq!(item(&app, &ids[0])["title"], name.trim());
    assert_eq!(item(&app, &ids[1])["title"], name.trim());
    let exactly = "é".repeat(512);
    for valid in ["one/two\\three", &exactly] {
        app.ok(rename_item(&ids[0], valid));
        assert_eq!(item(&app, &ids[0])["title"], valid);
    }
    assert_eq!(item(&app, &ids[1])["title"], name.trim(), "same-title item must stay distinct");
    for invalid in [String::new(), "   ".into(), "bad\nname".into(), "é".repeat(513)] {
        assert_eq!(refused(&app, rename_item(&ids[0], &invalid)), ErrorCode::Invalid);
        assert_eq!(item(&app, &ids[0])["title"], exactly);
    }
    assert_eq!(item(&app, &ids[0])["path"], original["path"]);
    assert_eq!(item(&app, &ids[1])["path"], other["path"]);
    let folder = app.ok(Request::FolderCreate { name: "Locker".into() })["id"].as_str().unwrap().to_owned();
    app.ok(Request::LibraryMove { ids: vec![ids[1].clone()], folder: Some(folder.clone()) });
    app.ok(Request::FolderLock { id: folder, locked: Some(true), hidden: None });
    app.ok(Request::LibraryRemove { ids: vec![ids[0].clone()] });
    assert_eq!(refused(&app, rename_item(&ids[0], "stale item")), ErrorCode::NotFound);
    inactive(&app);
    app.quit();

    app.launch();
    assert_eq!(refused(&app, rename_item(&ids[1], "cannot rename while locked")), ErrorCode::Locked);
    assert!(!app.ok(Request::LibraryList).to_string().contains(&ids[1]));
    inactive(&app);
    app.quit();

    app.launch_unlocked();
    assert_eq!(item(&app, &ids[1])["title"], name.trim());
    assert_eq!(std::fs::read(app.path().join("one.png")).unwrap(), support::PNG);
    assert_eq!(std::fs::read(app.path().join("two.png")).unwrap(), support::PNG);
    inactive(&app);
    app.quit();
}
