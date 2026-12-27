//! Run on a disposable, logged-in macOS desktop with --ignored --test-threads=1.
mod support;

use livewall::proto::Request;
use serde_json::json;
use support::Sandbox;

#[test]
#[ignore = "launches the native macOS app with isolated settings"]
fn adaptive_frame_rate_targets_and_disable_survive_restart() {
    let app = Sandbox::new("adaptive-fps");
    app.launch();
    let get = || app.ok(Request::SettingsGet);
    let rules = || app.ok(Request::Rules);
    let set = |patch| app.ok(Request::SettingsSet { patch });
    assert_eq!(get()["adaptive_fps"], false);
    set(json!({"scenes":{"fps_limit":120}}));
    assert_eq!(rules()["scene_fps_target"], 120);
    set(json!({"adaptive_fps": true}));
    let report = rules();
    let target = if report["limited_power"].as_bool().expect("power state") { 30 } else { 60 };
    assert_eq!(report["scene_fps_target"], target);
    assert_eq!(report["gif_fps_limit"], target);
    assert_eq!(get()["scenes"]["fps_limit"], 120);
    app.quit();
    app.launch();
    assert_eq!(get()["adaptive_fps"], true);
    assert_eq!(get()["scenes"]["fps_limit"], 120);
    set(json!({"adaptive_fps": false}));
    assert_eq!(rules()["scene_fps_target"], 120);
    assert!(rules()["gif_fps_limit"].is_null());
    app.quit();
}
