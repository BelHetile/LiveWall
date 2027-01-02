//! What files of every version say about the Lock Screen, and that a choice
//! for it changes nothing else.
use super::lock_candidate;
use crate::model::{Library, LockAssignment};
use proto::HotkeyScope;
use serde_json::json;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn saved() -> Library {
    serde_json::from_value(json!({
        "items":[
            {"id":id(1),"kind":"video","title":"Desktop fixture","path":"/fixture/1.mp4",
             "added_at":"1970-01-01T00:00:00Z","still_time":1.25,
             "hotkey":{"combo":{"key":"1","modifiers":["control"]},"scope":"desktop"}},
            {"id":id(2),"kind":"gif","title":"Lock fixture","path":"/fixture/2.gif",
             "added_at":"1970-01-01T00:00:00Z","still_time":2.5,
             "hotkey":{"combo":{"key":"2","modifiers":["control"]},"scope":"lock"}},
            {"id":id(3),"kind":"image","title":"Both fixture","path":"/fixture/3.png",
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
fn a_choice_for_the_lock_screen_changes_nothing_else_in_the_file() {
    let baseline = saved();
    let wire = serde_json::to_value(&baseline).unwrap();
    let reopened: Library = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(reopened, baseline);
    assert_eq!(reopened.items[1].hotkey.as_ref().unwrap().scope, HotkeyScope::Lock);
    assert_eq!(reopened.items[2].hotkey.as_ref().unwrap().scope, HotkeyScope::Both);

    for chosen in
        [Some(LockAssignment { item: id(3), time: 0.0 }), None, Some(LockAssignment { item: id(1), time: 1.75 })]
    {
        let edited = lock_candidate(&reopened, chosen);
        let mut expected = wire.clone();
        expected["placement"]["lock"] = serde_json::to_value(chosen).unwrap();
        assert_eq!(serde_json::to_value(&edited).unwrap(), expected);
        let restarted: Library = serde_json::from_value(expected).unwrap();
        assert_eq!(restarted, edited);
    }
    assert_eq!(serde_json::to_value(&reopened).unwrap(), wire, "the candidate never changes the library itself");
}

#[test]
fn a_private_choice_counts_as_following_the_desktop() {
    let mut library = saved();
    assert_eq!(library.lock_screen(), Some(LockAssignment { item: id(2), time: 12.5 }));
    let folder = library.create_folder("private".into());
    assert!(library.set_folder_flags(folder, Some(true), None));
    library.move_items(&[id(2)], Some(folder));
    assert_eq!(library.lock_screen(), None);
    assert!(library.placement.lock.is_some(), "it is back when the folder is public again");
    assert!(library.set_folder_flags(folder, Some(false), None));
    assert_eq!(library.lock_screen(), Some(LockAssignment { item: id(2), time: 12.5 }));
}
