//! Native disposable-profile check; the raw test executable has no signed Sparkle
//! configuration. Never start an update or contact a production feed.
mod support;

use livewall::proto::Request;
use serde_json::{Value, json};
use support::Sandbox;

fn disabled_update_item(menu: &Value, title: &str) {
    let item = menu["items"]
        .as_array()
        .expect("menu items")
        .iter()
        .find(|item| item["title"].as_str() == Some(title))
        .unwrap_or_else(|| panic!("missing updater menu item: {title}"));
    assert_eq!(item["enabled"], false, "an unconfigured updater must never be selectable");
}

#[test]
#[ignore = "launches the native app with isolated data; requires exclusive disposable LiveWall session"]
fn isolated_user_without_update_configuration_has_disabled_localized_controls() {
    let app = Sandbox::new("updater-unconfigured");
    app.launch();
    let mut expected = app.ok(Request::SettingsGet);
    for (language, title) in [("en", "Check for Updates…"), ("ru", "Проверить обновления…")] {
        app.ok(Request::SettingsSet { patch: json!({"language":language}) });
        expected["language"] = json!(language);
        assert_eq!(app.ok(Request::SettingsGet), expected, "language is the only settings change");
        disabled_update_item(&app.ok(Request::Menu), title);
    }
    app.quit();
    app.launch();
    assert_eq!(app.ok(Request::SettingsGet), expected);
    disabled_update_item(&app.ok(Request::Menu), "Проверить обновления…");
    assert!(app.ok(Request::LibraryList)["items"].as_array().unwrap().is_empty());
    assert_eq!(app.ok(Request::Status)["current"], json!(null));
    app.quit();
}
