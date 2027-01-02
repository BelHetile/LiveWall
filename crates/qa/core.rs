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
#[path = "../app/src/opening.rs"]
pub mod opening;
#[path = "../app/src/playlist.rs"]
pub mod playlist;
#[path = "../app/src/random.rs"]
pub mod random;
#[path = "../app/src/rules.rs"]
pub mod rules;
#[path = "../app/src/store.rs"]
pub mod store;
#[path = "../app/src/update_plan.rs"]
pub(crate) mod update_plan;

// The production artwork planner is deliberately pure: exercise the exact
// same bounded demand code and nested stress tests without AppKit.
#[path = "../app/src/ui/artwork.rs"]
mod artwork;
mod calendar_stress;
#[path = "../app/src/ui/inspector/input.rs"]
mod editor_input;
#[path = "../app/src/ui/folder_positions.rs"]
mod folder_positions;
mod input_budget;
#[path = "../app/src/engine/old_stills.rs"]
mod old_stills;
#[path = "../app/src/ui/playlist_rows.rs"]
mod playlist_rows;
#[path = "../app/src/ui/private_presentation.rs"]
mod private_presentation;
#[path = "../app/src/ui/settings/recorder_input.rs"]
mod recorder_input;
mod reference_stress;
#[path = "../app/src/engine/restore_readback.rs"]
mod restore_readback;
#[path = "../app/src/engine/retired_lease.rs"]
mod retired_lease;
#[path = "../app/src/ui/playlist_editor/schedule_input.rs"]
mod schedule_input;
#[path = "../app/src/ui/inspector/slider_value.rs"]
mod slider_value;
#[path = "../app/src/ui/tile_target.rs"]
mod tile_target;
#[path = "../app/src/ui/wall_layout.rs"]
mod wall_layout;
#[path = "../app/src/ui/weight_measure.rs"]
mod weight_measure;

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

type FixtureIndex = std::collections::BTreeMap<model::ItemId, (String, Option<model::FolderId>)>;

fn fixture_library(ids: &[model::ItemId]) -> (model::Library, FixtureIndex) {
    let mut library = model::Library::default();
    let mut expected = FixtureIndex::new();
    for (index, id) in ids.iter().enumerate() {
        let title = format!("fixture {index}");
        let fixture: model::Item = serde_json::from_value(json!({
            "id": id, "kind": "image", "path": format!("fixture-{index}.png"),
            "title": title, "added_at": "1970-01-01T00:00:00Z"
        }))
        .expect("legacy minimal item");
        library.items.push(fixture);
        expected.insert(*id, (title, None));
    }
    return (library, expected);
}

#[test]
fn repeated_library_edits_and_restarts_match_an_independent_index() {
    use std::collections::{BTreeMap, BTreeSet};

    use model::{FolderId, ItemId, Library};
    use uuid::Uuid;

    let dir = tempfile::tempdir().expect("isolated library");
    let path = dir.path().join("library.json");
    let ids: Vec<ItemId> = (1..=12_u128).map(Uuid::from_u128).collect();
    let (mut library, mut expected) = fixture_library(&ids);
    library.placement.default.item = Some(ids[0]);
    let placement = library.placement.clone();
    let mut folders = BTreeMap::<FolderId, (String, Option<String>)>::new();
    let mut order = Vec::new();
    for name in ["Initial", "Тест"] {
        let id = library.create_folder(name.into());
        order.push(id);
        folders.insert(id, (name.into(), None));
    }
    let missing = Uuid::from_u128(u128::MAX);
    let mut seed = 0x7d31_922a_u32;
    let mut choose = |len: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        usize::from(seed.to_le_bytes()[0]) % len
    };

    for step in 0..84 {
        let folder = order[choose(order.len())];
        let item = ids[choose(ids.len())];
        match step % 7 {
            0 => {
                let name = format!("Папка {step} 🖼");
                let id = library.create_folder(name.clone());
                order.push(id);
                assert!(folders.insert(id, (name, None)).is_none());
            }
            1 => {
                let title = format!("Renamed {step}");
                assert!(library.rename_item(item, title.clone()));
                expected.get_mut(&item).unwrap().0 = title;
                assert!(!library.rename_item(missing, "must not appear".into()));
            }
            2 => {
                let destination = (choose(2) == 1).then_some(folder);
                let second = ids[choose(ids.len())];
                let selected = [item, second, item, missing];
                let unique: BTreeSet<_> = [item, second].into_iter().collect();
                assert_eq!(library.move_items(&selected, destination), unique.len());
                for id in unique {
                    expected.get_mut(&id).unwrap().1 = destination;
                }
            }
            3 => {
                let name = format!("Folder {step}");
                assert!(library.rename_folder(folder, name.clone()));
                folders.get_mut(&folder).unwrap().0 = name;
                assert!(!library.rename_folder(missing, "unused".into()));
            }
            4 => {
                let icon = Some("symbol:star".to_string());
                assert!(library.set_folder_icon(folder, icon.clone()));
                folders.get_mut(&folder).unwrap().1 = icon;
            }
            5 => {
                let count = folders.values().filter(|(_, icon)| icon.as_deref() == Some("symbol:star")).count();
                assert_eq!(library.drop_icon("symbol:star"), count);
                for (_, icon) in folders.values_mut() {
                    if icon.as_deref() == Some("symbol:star") {
                        *icon = None;
                    }
                }
            }
            _ => {
                let count = expected.values().filter(|(_, assigned)| *assigned == Some(folder)).count();
                assert_eq!(library.delete_folder(folder), Some(count));
                assert_eq!(library.delete_folder(folder), None);
                folders.remove(&folder);
                order.retain(|id| *id != folder);
                for (_, assigned) in expected.values_mut() {
                    if *assigned == Some(folder) {
                        *assigned = None;
                    }
                }
            }
        }
        let actual: BTreeMap<_, _> =
            library.items.iter().map(|item| (item.id, (item.title.clone(), item.folder))).collect();
        assert_eq!(library.items.len(), expected.len(), "item duplication after operation {step}");
        assert_eq!(actual, expected, "item state after operation {step}");
        let actual_folders: BTreeMap<_, _> =
            library.folders.iter().map(|folder| (folder.id, (folder.name.clone(), folder.icon.clone()))).collect();
        assert_eq!(library.folders.len(), folders.len());
        assert_eq!(actual_folders, folders, "folder state after operation {step}");
        assert_eq!(library.placement, placement);
        if step % 7 == 6 {
            store::save(&path, &library).expect("save after edits");
            let (loaded, warning) = store::load::<Library>(&path);
            assert!(warning.is_none());
            assert_eq!(loaded, library);
            library = loaded;
        }
    }
}

#[test]
fn persistent_settings_reject_mixed_invalid_patches_without_losing_valid_state() {
    let dir = tempfile::tempdir().expect("isolated preferences");
    let path = dir.path().join("settings.json");
    let mut settings = Settings::default();
    for (input, normalized) in [(0, (0.0, 0.25, 15, 1, 15)), (9999, (1.0, 4.0, 120, 1440, 120))] {
        let changes = json!({
            "volume": input, "speed": input, "optimize_fps_limit": input,
            "rotate_minutes": input, "privacy":{"idle_minutes":input, "hide_desktop":true},
            "scenes":{"fps_limit":input}, "adaptive_fps":true, "muted":true
        });
        apply_patch(&mut settings, &changes).unwrap();
        assert_eq!(
            (
                settings.volume,
                settings.speed,
                settings.optimize_fps_limit,
                settings.rotate_minutes,
                settings.scenes.fps_limit
            ),
            normalized
        );
        assert_eq!(settings.privacy.idle_minutes, normalized.3);
        assert!(settings.privacy.hide_desktop && settings.muted);
        store::save(&path, &settings).unwrap();
        let (loaded, warning) = store::load::<Settings>(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, settings);
        let before = std::fs::read(&path).unwrap();
        for invalid in [
            json!({"muted":false,"privacy":{"idle_minutes":"invalid"}}),
            json!({"muted":false,"scenes":{"fps_limit":-1}}),
            json!({"muted":false,"adaptive_fps":42}),
            json!({"muted":false,"hotkeys":{"next":{"key":"A","modifiers":["invalid"]}}}),
            json!({"muted":false,"volume":{"not":"numeric"}}),
            json!([true, false]),
        ] {
            assert!(apply_patch(&mut settings, &invalid).is_err());
            assert_eq!(settings, loaded, "mixed failed patch partially changed settings");
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
    }
    apply_patch(
        &mut settings,
        &json!({"privacy":{"idle_minutes":null},"scenes":{"fps_limit":null},"adaptive_fps":false}),
    )
    .unwrap();
    assert_eq!(settings.privacy.idle_minutes, model::Privacy::default().idle_minutes);
    assert_eq!(settings.scene_fps(true), model::Scenes::default().fps_limit);
    assert!(settings.privacy.hide_desktop && settings.muted);
    store::save(&path, &settings).unwrap();
    assert_eq!(store::load::<Settings>(&path), (settings, None));
}

#[test]
fn artwork_metrics_wire_contains_only_bounded_numeric_counts_and_visibility() {
    // Keep diagnostic measurements path/UUID-free on portable CI too.
    let metrics = artwork::Metrics {
        visible: true,
        tiles: 24,
        viewport: 16,
        demanded: 20,
        retained: 12,
        estimated_bytes: 4096,
        peak_retained: 19,
        peak_estimated_bytes: 8192,
        evicted: 7,
        pending: 5,
        peak_pending: 12,
        completed: 42,
        cancelled: 3,
    };
    assert_eq!(
        serde_json::to_value(metrics).unwrap(),
        json!({
            "visible":true,"tiles":24,"viewport":16,"demanded":20,"retained":12,
            "estimated-bytes":4096,"peak-retained":19,"peak-estimated-bytes":8192,
            "evicted":7,"pending":5,"peak-pending":12,"completed":42,"cancelled":3
        })
    );
}
