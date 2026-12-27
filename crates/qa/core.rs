//! Compile the production modules themselves on hosts without `AppKit`.
//! This is a test-only package; no alternative implementations are used.
#[path = "../app/src/geometry.rs"]
pub mod geometry;
#[path = "../app/src/hotkey.rs"]
pub mod hotkey;
#[path = "../app/src/i18n.rs"]
pub mod i18n;
#[path = "../app/src/jobs.rs"]
pub mod jobs;
#[path = "../app/src/model.rs"]
pub mod model;
#[path = "../app/src/random.rs"]
pub mod random;
#[path = "../app/src/rules.rs"]
pub mod rules;
#[path = "../app/src/store.rs"]
pub mod store;

use model::{Settings, WallpaperTint, apply_patch};
use serde_json::json;

#[test]
fn older_user_profile_can_switch_tint_without_losing_other_preferences() {
    let dir = tempfile::tempdir().expect("isolated data directory");
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"muted":true,"appearance":{"theme":"Ocean","list":true}}"#).unwrap();
    let (mut current, warning) = store::load::<Settings>(&path);
    assert!(warning.is_none());
    assert_eq!(current.appearance.wallpaper_tint, WallpaperTint::Original);
    for mode in [WallpaperTint::MacosAccent, WallpaperTint::Theme, WallpaperTint::Original] {
        apply_patch(&mut current, &json!({"appearance":{"wallpaper_tint":mode}})).unwrap();
        store::save(&path, &current).expect("save");
        let (loaded, warning) = store::load::<Settings>(&path);
        assert!(warning.is_none());
        assert_eq!(loaded.appearance.wallpaper_tint, mode);
        assert_eq!(loaded.appearance.theme, "Ocean");
        assert!(loaded.muted && loaded.appearance.list);
        current = loaded;
    }
    let previous = serde_json::to_value(&current).unwrap();
    assert!(apply_patch(&mut current, &json!({"muted":false,"appearance":{"wallpaper_tint":"invalid"}})).is_err());
    assert_eq!(serde_json::to_value(current).unwrap(), previous, "failed patch was not atomic");
}
