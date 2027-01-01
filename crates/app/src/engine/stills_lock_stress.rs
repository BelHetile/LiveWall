//! Which pictures macOS gets, under any choice for the Lock Screen. No
//! window, setter, file or decoder is used.
use super::{protected, scope, still_choice};
use crate::model::{Assignment, Availability, Item, Library, LockAssignment};
use serde_json::json;
use uuid::Uuid;

const A: &str = "12345678-abcd-4abc-8abc-000000000001";
const B: &str = "12345678-abcd-4abc-8abc-000000000002";
const INHERITED: &str = "12345678-abcd-4abc-8abc-000000000003";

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
        item(4, None, 19.0, Availability::Available), // on no desktop
    ];
    lib.placement.safe_default = Some(id(1));
    lib.placement.safe.insert(A.into(), id(1));
    lib.placement.safe.insert(B.into(), id(1));
    lib
}

#[test]
fn only_a_public_wallpaper_that_is_there_replaces_the_picture_of_a_desktop() {
    let mut lib = base();
    lib.placement.default.item = Some(id(1));
    for (chosen, shown) in [
        (id(1), (id(1), 55.0)),
        (id(4), (id(4), 55.0)),
        (id(2), (id(1), 1.25)),
        (id(3), (id(1), 1.25)),
        (id(999), (id(1), 1.25)),
    ] {
        lib.placement.lock = Some(LockAssignment { item: chosen, time: 55.0 });
        lib.placement.shortcut_lock_back = Some(LockAssignment { item: chosen, time: 12.0 });
        for space in [A, B] {
            assert_eq!(still_choice(&lib, &scope(space)), Some(shown));
            assert!(!protected(&lib, &scope(space)) && !lib.blanked(space));
        }
    }

    lib.placement.default.item = None;
    for chosen in [id(1), id(2), id(3), id(4), id(999)] {
        lib.placement.lock = Some(LockAssignment { item: chosen, time: 55.0 });
        assert_eq!(still_choice(&lib, &scope(A)), None);
        assert!(!protected(&lib, &scope(A)) && !lib.blanked(A));
    }
}

#[test]
fn seeded_choices_never_protect_or_revert_a_desktop_or_show_a_private_wallpaper() {
    for seed in [0xD15A_11A5_u64, 0xC0FF_EE61, 0xBADC_0FFE, 0x9E37_7907] {
        let mut bits = seed;
        for tick in 0..96 {
            let mut original = base();
            original.placement.default = assignment(next(&mut bits));
            original.placement.spaces.insert(A.into(), assignment(next(&mut bits)));
            original.placement.spaces.insert(B.into(), assignment(next(&mut bits)));
            let choices = [
                None,
                Some(LockAssignment { item: id(1), time: 59.0 }),
                Some(LockAssignment { item: id(2), time: 33.25 }),
                Some(LockAssignment { item: id(3), time: 0.0 }),
                Some(LockAssignment { item: id(4), time: 7.5 }),
                Some(LockAssignment { item: id(999), time: 1.0 }),
            ];
            for lock in choices {
                let mut edited = original.clone();
                edited.placement.lock = lock;
                edited.placement.shortcut_lock_back =
                    choices[usize::try_from(next(&mut bits) % u64::try_from(choices.len()).unwrap()).unwrap()];
                let chosen = lock.filter(|lock| [id(1), id(4)].contains(&lock.item)).map(|lock| (lock.item, lock.time));
                for space in [A, B, INHERITED] {
                    let place = format!("seed {seed:x} tick {tick} space {space}");
                    let own = still_choice(&original, &scope(space));
                    let covered = own.is_some() || protected(&original, &scope(space));
                    let shown = still_choice(&edited, &scope(space));
                    assert_eq!(shown, chosen.filter(|_| covered).or(own), "{place}");
                    assert_ne!(shown.map(|(item, _)| item), Some(id(2)), "{place}");
                    assert_eq!(edited.blanked(space), original.blanked(space), "{place}");
                    assert_eq!(protected(&edited, &scope(space)), protected(&original, &scope(space)), "{place}");
                }
            }
        }
    }
}

#[test]
fn conflicting_names_of_a_desktop_and_a_private_choice_never_feed_its_picture() {
    let mut lib = base();
    let raw = A.to_ascii_uppercase();
    lib.placement.default.item = Some(id(1));
    lib.placement.spaces.insert(raw.clone(), Assignment { item: Some(id(2)), ..Default::default() });
    lib.placement.safe.insert(raw.clone(), id(1));
    lib.placement.lock = Some(LockAssignment { item: id(2), time: 57.0 });
    assert!(protected(&lib, &scope(&raw)));
    assert_eq!(still_choice(&lib, &scope(&raw)), Some((id(1), 1.25)));
    // The picture may not show the private wallpaper even if that very frame
    // was chosen and no public one is available.
    for entry in &mut lib.items {
        if entry.id == id(1) || entry.id == id(4) {
            entry.availability = Availability::Unavailable;
        }
    }
    assert!(protected(&lib, &scope(&raw)));
    assert_eq!(still_choice(&lib, &scope(&raw)), None);
    for entry in &mut lib.items {
        if entry.id == id(1) || entry.id == id(4) {
            entry.availability = Availability::Available;
        }
    }
    // A conflicting canonical alias must not activate either persisted
    // spelling. Keep both historical rows, resolving only the global origin.
    lib.placement.spaces.insert(A.to_string(), Assignment { item: Some(id(4)), ..Default::default() });
    for space in [raw.as_str(), A] {
        assert!(!protected(&lib, &scope(space)));
        assert_eq!(still_choice(&lib, &scope(space)), Some((id(1), 1.25)));
    }
    lib.placement.default.item = None;
    for space in [raw.as_str(), A] {
        assert!(!protected(&lib, &scope(space)));
        assert_eq!(still_choice(&lib, &scope(space)), None);
    }
    assert_eq!(lib.placement.spaces.len(), 2);
}
