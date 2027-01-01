//! Reduced portable typed-placement model tests. This target compiles the
//! production model/hotkey and actual shared pure assignment modules.
//! No App/Engine/OS authority or mock renderer. The ordinary portable
//! suite also compiles the model modules; these are not distinct old tests.
#[path = "../app/src/hotkey.rs"]
pub mod hotkey;
#[path = "../app/src/model.rs"]
pub mod model;

use model::scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey};
use model::{Assignment, Item, ItemId, Library, PlaylistEdit};
mod mixed_requests;

use serde_json::json;
use uuid::Uuid;

fn id(value: u128) -> ItemId {
    Uuid::from_u128(value)
}

fn item(value: u128) -> Item {
    serde_json::from_value(json!({
        "id": id(value), "kind": "image", "path": format!("fixture-{value}.png"),
        "title":"fixture", "added_at":"2024-01-01T00:00:00Z"
    }))
    .unwrap()
}

fn target(display: u128, space: u128) -> ScopedTarget {
    ScopedTarget::Space {
        display: DisplayKey::parse(&id(display).to_string()).unwrap(),
        space: VerifiedSpaceKey::parse(&id(space).to_string()).unwrap(),
    }
}

#[test]
fn actual_legacy_library_model_omits_empty_scopes_and_roundtrips_typed_rows() {
    // Real model serde, not a fixture struct substituting Placement.
    let mut legacy: Library = serde_json::from_value(json!({
        "placement": {
            "default": {"item":id(1)},
            "spaces": {"old raw": {"item":id(2)}},
            "lock": {"item":id(3),"time":0.0},
            "safe_default":id(2)
        },
        "items":[item(1),item(2),item(3)]
    }))
    .unwrap();
    let before = serde_json::to_value(&legacy).unwrap();
    assert!(before["placement"].get("display_targets").is_none());
    let saved = serde_json::to_vec(&legacy).unwrap();
    assert_eq!(serde_json::from_slice::<Library>(&saved).unwrap(), legacy);
    let first = target(10, 11);
    let second = target(20, 21);
    legacy
        .placement
        .display_targets
        .set_assignment(&first, Assignment { item: Some(id(1)), ..Default::default() })
        .unwrap();
    legacy
        .placement
        .display_targets
        .set_assignment(&second, Assignment { item: Some(id(2)), ..Default::default() })
        .unwrap();
    let typed = serde_json::to_vec(&legacy).unwrap();
    assert_eq!(serde_json::from_slice::<Library>(&typed).unwrap(), legacy);
    legacy.placement.display_targets.clear_bindings();
    assert_eq!(serde_json::to_value(&legacy).unwrap(), before);
}

#[test]
fn actual_library_playlist_edit_delete_and_missing_members_reconcile_detached_typed_rows() {
    let a = id(1);
    let b = id(2);
    let first = target(10, 11);
    let detached = target(20, 21);
    let static_other = target(30, 31);
    let mut library = Library { items: vec![item(1), item(2), item(3)], ..Default::default() };
    let list = library
        .create_playlist(PlaylistEdit { name: Some("fixture".into()), items: Some(vec![a, b]), ..Default::default() })
        .unwrap();
    library.placement.default = Assignment { item: Some(a), playlist: Some(list), ..Default::default() };
    for scope in [&first, &detached] {
        library
            .placement
            .display_targets
            .set_assignment(scope, Assignment { item: Some(a), playlist: Some(list), ..Default::default() })
            .unwrap();
    }
    library
        .placement
        .display_targets
        .set_assignment(&static_other, Assignment { item: Some(id(3)), ..Default::default() })
        .unwrap();
    library.edit_playlist(list, None, PlaylistEdit { items: Some(vec![b]), ..Default::default() }).unwrap();
    assert_eq!(library.placement.default.item, None);
    for scope in [&first, &detached] {
        let row = library.placement.display_targets.assignment(scope).unwrap();
        assert_eq!(row.item, None);
        assert_eq!(row.playlist, Some(list));
    }
    library.placement.display_targets.assignment_mut(&first).unwrap().item = Some(b);
    library.delete_playlist(list, None).unwrap();
    let row = library.placement.display_targets.assignment(&first).unwrap();
    assert_eq!(row.item, Some(b));
    assert_eq!(row.playlist, None);
    assert!(library.placement.display_targets.assignment(&detached).is_none());
    assert_eq!(library.placement.display_targets.assignment(&static_other).unwrap().item, Some(id(3)));
    // Exact removal helper acts across all saved rows; no display attendance.
    library.placement.display_targets.forget_items(&[b]);
    assert!(library.placement.display_targets.assignment(&first).is_none());
    assert_eq!(library.placement.display_targets.assignment(&static_other).unwrap().item, Some(id(3)));
}
