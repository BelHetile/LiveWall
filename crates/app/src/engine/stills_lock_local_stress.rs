//! Pure desktop-choice invariance under arbitrary local Lock preview intent.
//! No native window, setter, file or media decoder is used.
use super::{desktop_still_choice, protected_space};
use crate::model::{Assignment, Availability, Item, Library, LockAssignment};
use serde_json::json;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn item(value: u128, folder: Option<Uuid>, time: f32, availability: Availability) -> Item {
    let mut entry: Item = serde_json::from_value(json!({
        "id": id(value), "kind": "video", "path": format!("/fixture/{value}.mp4"),
        "title":format!("Fixture {value}"), "added_at":"1970-01-01T00:00:00Z",
        "folder":folder, "duration":60.0, "still_time":time
    }))
    .unwrap();
    entry.availability = availability;
    entry
}

fn next(bits: &mut u64) -> u64 {
    *bits ^= *bits << 13;
    *bits ^= *bits >> 7;
    *bits ^= *bits << 17;
    *bits
}

fn assignment(choice: u64) -> Assignment {
    match choice % 5 {
        0 => Assignment { item: Some(id(1)), ..Default::default() },
        1 => Assignment { item: Some(id(2)), ..Default::default() },
        2 => Assignment { item: Some(id(3)), ..Default::default() },
        3 => Assignment::default(),
        _ => Assignment { playlist: Some(id(90)), ..Default::default() }, // explicitly bound empty
    }
}

fn base() -> Library {
    let mut lib = Library::default();
    let private = lib.create_folder("Fixture private".into());
    lib.set_folder_flags(private, Some(true), Some(true));
    lib.items = vec![
        item(1, None, 1.25, Availability::Available),
        item(2, Some(private), 4.5, Availability::Available),
        item(3, None, 8.0, Availability::Unavailable),
        item(4, None, 19.0, Availability::Available), // preview-only
    ];
    lib.placement.safe_default = Some(id(1));
    lib.placement.safe.insert("A".into(), id(1));
    lib.placement.safe.insert("B".into(), id(1));
    lib
}

#[test]
fn explicit_local_frame_of_same_or_different_item_never_changes_actual_desktop_time() {
    let mut lib = base();
    lib.placement.default.item = Some(id(1));
    for local in [id(1), id(2), id(3), id(4), id(999)] {
        lib.placement.lock = Some(LockAssignment { item: local, time: 55.0 });
        lib.placement.shortcut_lock_back = Some(LockAssignment { item: local, time: 12.0 });
        assert_eq!(desktop_still_choice(&lib, "A", true, true), Some((id(1), 1.25)));
        assert_eq!(desktop_still_choice(&lib, "B", false, false), Some((id(1), 1.25)));
        assert!(!protected_space(&lib, "A", false));
        assert!(!lib.blanked("A"));
    }

    lib.placement.default.item = None;
    for local in [id(1), id(2), id(3), id(4), id(999)] {
        lib.placement.lock = Some(LockAssignment { item: local, time: 55.0 });
        for (reveal, unlocked) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(desktop_still_choice(&lib, "A", reveal, unlocked), None);
            assert!(!protected_space(&lib, "A", reveal));
            assert!(!lib.blanked("A"));
        }
    }
}

#[test]
fn seeded_local_preview_and_legacy_history_never_drive_native_choice_protect_or_revert() {
    for seed in [0xD15A_11A5_u64, 0xC0FF_EE61, 0xBADC_0FFE, 0x9E37_7907] {
        let mut bits = seed;
        for tick in 0..96 {
            let mut original = base();
            original.placement.default = assignment(next(&mut bits));
            original.placement.spaces.insert("A".into(), assignment(next(&mut bits)));
            original.placement.spaces.insert("B".into(), assignment(next(&mut bits)));
            let choices = [
                None,
                Some(LockAssignment { item: id(1), time: 59.0 }),
                Some(LockAssignment { item: id(2), time: 33.25 }),
                Some(LockAssignment { item: id(3), time: 0.0 }),
                Some(LockAssignment { item: id(4), time: 7.5 }),
                Some(LockAssignment { item: id(999), time: 1.0 }),
            ];
            for local in choices {
                let mut edited = original.clone();
                edited.placement.lock = local;
                edited.placement.shortcut_lock_back =
                    choices[usize::try_from(next(&mut bits) % u64::try_from(choices.len()).unwrap()).unwrap()];
                for space in ["A", "B", "inherited"] {
                    assert_eq!(edited.blanked(space), original.blanked(space), "seed {seed:x} tick {tick}");
                    for (reveal, unlocked) in [(true, true), (true, false), (false, true), (false, false)] {
                        assert_eq!(
                            desktop_still_choice(&edited, space, reveal, unlocked),
                            desktop_still_choice(&original, space, reveal, unlocked),
                            "seed {seed:x} tick {tick} space {space}",
                        );
                        assert_eq!(
                            protected_space(&edited, space, reveal),
                            protected_space(&original, space, reveal),
                            "seed {seed:x} tick {tick} protection {space}",
                        );
                    }
                }
            }
        }
    }
}
