//! Pure legacy disk compatibility and local-only candidate mutation tests.
use super::{desktop_hotkey_move, local_lock_candidate, native_lock_unavailable};
use crate::model::{Library, LockAssignment};
use proto::{ErrorCode, HotkeyScope, ResponseBody};
use serde_json::json;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn legacy() -> Library {
    serde_json::from_value(json!({
        "items":[
            {"id":id(1),"kind":"video","title":"Desktop fixture","path":"/fixture/1.mp4",
             "added_at":"1970-01-01T00:00:00Z","still_time":1.25,
             "hotkey":{"combo":{"key":"1","modifiers":["control"]},"scope":"desktop"}},
            {"id":id(2),"kind":"gif","title":"Legacy Lock fixture","path":"/fixture/2.gif",
             "added_at":"1970-01-01T00:00:00Z","still_time":2.5,
             "hotkey":{"combo":{"key":"2","modifiers":["control"]},"scope":"lock"}},
            {"id":id(3),"kind":"image","title":"Legacy Both fixture","path":"/fixture/3.png",
             "added_at":"1970-01-01T00:00:00Z",
             "hotkey":{"combo":{"key":"3","modifiers":["control"]},"scope":"both"}}
        ],
        "playlists":[{"id":id(10),"name":"Fixture list","items":[id(1),id(2)],"revision":7}],
        "placement":{
            "default":{"item":id(1),"playlist":id(10)},
            "spaces":{"A":{"item":id(2)},"B":{"item":null}},
            "lock":{"item":id(2),"time":12.5},
            "safe_default":id(1),"safe":{"A":id(1)},
            "shortcut_back":id(1),"shortcut_lock_back":{"item":id(3),"time":4.0}
        }
    }))
    .unwrap()
}

#[test]
fn old_lock_scopes_and_history_round_trip_but_only_preview_field_changes_on_local_save_clear() {
    let baseline = legacy();
    let original_wire = serde_json::to_value(&baseline).unwrap();
    let reopened: Library = serde_json::from_value(original_wire.clone()).unwrap();
    assert_eq!(reopened, baseline);
    assert_eq!(reopened.items[1].hotkey.as_ref().unwrap().scope, HotkeyScope::Lock);
    assert_eq!(reopened.items[2].hotkey.as_ref().unwrap().scope, HotkeyScope::Both);

    for desired in
        [Some(LockAssignment { item: id(3), time: 0.0 }), None, Some(LockAssignment { item: id(1), time: 1.75 })]
    {
        let edited = local_lock_candidate(&reopened, desired);
        let mut expected = original_wire.clone();
        expected["placement"]["lock"] = serde_json::to_value(desired).unwrap();
        assert_eq!(serde_json::to_value(&edited).unwrap(), expected);
        let restarted: Library = serde_json::from_value(expected).unwrap();
        assert_eq!(restarted, edited);
    }
    assert_eq!(serde_json::to_value(&reopened).unwrap(), original_wire, "candidate never mutates old model");
}

#[test]
fn disabled_legacy_lock_and_both_have_no_desktop_half_or_successful_native_response() {
    let old = legacy();
    let preserved = serde_json::to_value(&old).unwrap();
    for scope in [HotkeyScope::Lock, HotkeyScope::Both] {
        for active in [true, false] {
            for back in [Some(id(1)), None] {
                assert!(desktop_hotkey_move(scope, active, back).is_none());
            }
        }
    }
    let unavailable = native_lock_unavailable();
    let serialized = serde_json::to_value(&unavailable).unwrap().to_string();
    assert!(matches!(unavailable.body, ResponseBody::Err(error) if error.code == ErrorCode::NotImplemented));
    assert!(!serialized.contains(&id(2).to_string()) && !serialized.contains(&id(3).to_string()));
    assert_eq!(serde_json::to_value(&old).unwrap(), preserved);
}
