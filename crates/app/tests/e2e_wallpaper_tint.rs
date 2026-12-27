//! Run on a disposable, logged-in macOS desktop with --ignored --test-threads=1.
mod support;

use livewall::proto::{Request, ResponseBody};
use serde_json::json;
use support::Sandbox;

#[test]
#[ignore = "launches the native macOS app and updates isolated settings"]
fn new_user_can_change_restore_and_persist_the_wallpaper_tint() {
    let app = Sandbox::new("wallpaper-tint");
    app.launch();
    let get = || app.ok(Request::SettingsGet)["appearance"]["wallpaper_tint"].clone();
    let set = |value| Request::SettingsSet { patch: json!({"appearance":{"wallpaper_tint":value}}) };
    assert_eq!(get(), "original");
    for mode in ["macos-accent", "theme", "original", "theme"] {
        app.ok(set(mode));
        assert_eq!(get(), mode);
    }
    assert!(matches!(app.request(set("not-a-mode")).body, ResponseBody::Err(_)));
    assert_eq!(get(), "theme", "an invalid selection must not partially apply");
    app.quit();
    app.launch();
    assert_eq!(get(), "theme", "the selection must survive an app restart");
    app.ok(set("original"));
    assert_eq!(get(), "original");
    app.quit();
}
