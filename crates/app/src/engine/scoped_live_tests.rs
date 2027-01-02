use super::{LiveScope, Selection};
use crate::model::scoped_assignment::{BindingOrigin, DisplayKey, ScopedTarget, VerifiedSpaceKey};
use crate::model::{
    Assignment, Availability, FileTime, Folder, Item, ItemId, ItemKind, Library, MediaStorage, Playlist,
    SourceFingerprint, SourceIdentity,
};
use serde_json::json;
use uuid::Uuid;

const HERE: &str = "12345678-abcd-4abc-8abc-000000000001";
const THERE: &str = "12345678-abcd-4abc-8abc-000000000002";
const DESKTOP: &str = "12345678-abcd-4abc-8abc-000000000101";

fn id(n: u128) -> ItemId {
    Uuid::from_u128(n)
}

fn key(raw: &str) -> DisplayKey {
    DisplayKey::parse(raw).unwrap()
}

fn item(n: u128, kind: ItemKind) -> Item {
    let mut item: Item = serde_json::from_value(json!({
        "id": id(n), "kind": kind, "title": format!("{n}"), "path": format!("/fixture/{n}"),
        "added_at": "1970-01-01T00:00:00Z", "playable": true
    }))
    .unwrap();
    item.availability = Availability::Available;
    item
}

fn wallpaper(n: u128) -> Assignment {
    Assignment { item: Some(id(n)), ..Assignment::default() }
}

fn for_desktop(display: &str) -> ScopedTarget {
    ScopedTarget::Space { display: key(display), space: VerifiedSpaceKey::parse(DESKTOP).unwrap() }
}

fn choose(library: &mut Library, target: &ScopedTarget, n: u128) {
    library.placement.display_targets.set_assignment(target, wallpaper(n)).unwrap();
}

/// 1 to 3 are images, 4 is in a locked folder, 5 a video. All desktops show 1.
fn library() -> Library {
    let mut library = Library::default();
    let locked = id(80);
    library.folders.push(Folder { id: locked, name: "Vault".into(), icon: None, locked: true, hidden: false });
    library.items = (1..=4).map(|n| item(n, ItemKind::Image)).collect();
    library.items[3].folder = Some(locked);
    library.items.push(item(5, ItemKind::Video));
    library.placement.default = wallpaper(1);
    library.placement.safe_default = Some(id(1));
    library
}

#[test]
fn a_desktop_shows_its_own_wallpaper_then_the_old_one_then_the_one_of_its_display() {
    let mut library = library();
    let spelled = DESKTOP.to_ascii_uppercase();
    let scope = |display: &str, primary| LiveScope::desktop(&key(display), &spelled, primary).unwrap();
    choose(&mut library, &for_desktop(HERE), 2);
    library.placement.spaces.insert(spelled.clone(), wallpaper(3));
    choose(&mut library, &ScopedTarget::Display(key(THERE)), 2);
    let here = scope(HERE, true);
    assert!(matches!(here.binding(&library).origin, BindingOrigin::VerifiedSpace(..)));
    assert_eq!(here.select(&library, false, false), Selection::Item(id(2)));
    // The same desktop moves to the other display.
    let there = scope(THERE, false);
    assert!(matches!(there.binding(&library).origin, BindingOrigin::LegacySpace(raw) if raw == spelled));
    assert_eq!(there.select(&library, false, false), Selection::Item(id(3)));
    // Under another spelling the old wallpaper is not the one of this desktop.
    let other = LiveScope::desktop(&key(THERE), DESKTOP, false).unwrap();
    assert!(matches!(other.binding(&library).origin, BindingOrigin::Display(_)));
    assert!(other.uses_typed_binding(&library) && !there.uses_typed_binding(&library));
}

#[test]
fn the_first_desktop_has_a_wallpaper_on_every_display() {
    let mut library = library();
    let first = |display: &str, primary| LiveScope::desktop(&key(display), "", primary).unwrap();
    library.placement.spaces.insert(String::new(), wallpaper(2));
    assert_eq!(first(HERE, true).select(&library, false, false), Selection::Item(id(2)));
    assert_eq!(first(HERE, true).library_space(), Some(""));
    // Every display has such a desktop, and the saved one was the one of the primary display.
    assert_eq!(first(THERE, false).select(&library, false, false), Selection::Item(id(1)));
    assert_eq!((first(THERE, false).raw_space(), first(THERE, false).library_space()), (Some(""), None));
    choose(&mut library, &ScopedTarget::Display(key(THERE)), 3);
    assert_eq!(first(THERE, false).select(&library, false, false), Selection::Item(id(3)));
    choose(&mut library, &ScopedTarget::Display(key(HERE)), 3);
    assert_eq!(first(HERE, true).select(&library, false, false), Selection::Item(id(2)));
    library.placement.spaces.clear();
    assert_eq!(first(HERE, true).select(&library, false, false), Selection::Item(id(3)));
}

#[test]
fn a_display_that_does_not_tell_its_desktops_shows_its_own_wallpaper() {
    let mut library = library();
    library.placement.spaces.insert(String::new(), wallpaper(2));
    let unknown = LiveScope::display(&key(HERE), true);
    assert_eq!(unknown.raw_space(), None);
    assert_eq!(unknown.select(&library, false, false), Selection::Item(id(1)));
    choose(&mut library, &ScopedTarget::Display(key(HERE)), 3);
    assert_eq!(unknown.select(&library, false, false), Selection::Item(id(3)));
    assert!(LiveScope::desktop(&key(HERE), "*", true).is_none(), "not a desktop");
}

#[test]
fn what_can_be_shown_depends_on_the_display_the_file_and_the_lock() {
    let mut library = library();
    choose(&mut library, &for_desktop(HERE), 2);
    library.placement.display_targets.remember_public(&for_desktop(HERE), id(1), true);
    let locked = library.items[3].folder;
    for kind in [ItemKind::Image, ItemKind::Gif, ItemKind::Video, ItemKind::Scene, ItemKind::Web] {
        for available in [false, true] {
            for private in [false, true] {
                library.items[1].kind = kind;
                library.items[1].availability =
                    if available { Availability::Available } else { Availability::Unavailable };
                library.items[1].folder = locked.filter(|_| private);
                for (primary, reveal, unlocked) in [
                    (false, false, false),
                    (false, true, false),
                    (false, true, true),
                    (true, false, false),
                    (true, true, false),
                    (true, true, true),
                ] {
                    let scope = LiveScope::desktop(&key(HERE), DESKTOP, primary).unwrap();
                    let expected = if private && !reveal {
                        Selection::Item(id(1))
                    } else if !available {
                        Selection::Unavailable
                    } else if !primary && !matches!(kind, ItemKind::Image | ItemKind::Gif) {
                        Selection::UnsupportedMaterial
                    } else {
                        Selection::Item(id(2))
                    };
                    assert_eq!(
                        scope.select(&library, reveal, unlocked),
                        expected,
                        "{kind:?} available={available} private={private} primary={primary} reveal={reveal}"
                    );
                    assert_eq!(scope.protected(&library, unlocked), private && !unlocked);
                }
            }
        }
    }
}

#[test]
fn a_playlist_shows_its_current_wallpaper_on_every_display() {
    let mut library = library();
    library.playlists.push(Playlist {
        id: id(90),
        name: "Mixed".into(),
        items: vec![id(1), id(2), id(4), id(5)],
        ..Playlist::default()
    });
    for (current, primary, other) in [
        (Some(2), Selection::Item(id(2)), Selection::Item(id(2))),
        (Some(5), Selection::Item(id(5)), Selection::UnsupportedMaterial),
        (None, Selection::Empty, Selection::Empty),
    ] {
        let bound = Assignment { item: current.map(id), playlist: Some(id(90)), ..Assignment::default() };
        library.placement.spaces.insert(DESKTOP.into(), bound);
        for (is_primary, expected) in [(true, primary), (false, other)] {
            let scope = LiveScope::desktop(&key(HERE), DESKTOP, is_primary).unwrap();
            assert_eq!(scope.select(&library, true, false), expected);
            assert!(scope.protected(&library, false), "one of its wallpapers is locked");
        }
    }
}

#[test]
fn only_a_public_file_outside_the_library_is_watched() {
    let mut library = library();
    let outside = |n: u128, kind, availability| {
        let mut entry = item(n, kind);
        entry.availability = availability;
        entry.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { volume: None, device: 1, inode: 1, birth: None },
                size: 1,
                modified: FileTime { seconds: 1, nanoseconds: 1 },
            },
        };
        entry
    };
    library.items.push(outside(10, ItemKind::Image, Availability::Unavailable));
    library.items.push(outside(11, ItemKind::Video, Availability::Available));
    library.items.push(outside(12, ItemKind::Web, Availability::Available));
    library.items.push(outside(13, ItemKind::Image, Availability::Available));
    library.items[8].folder = library.items[3].folder;
    let watched = |library: &Library, primary| {
        LiveScope::desktop(&key(HERE), DESKTOP, primary).unwrap().typed_reference_item(library)
    };
    for (chosen, primary, other) in [
        (2, None, None),
        (10, Some(id(10)), Some(id(10))),
        (11, Some(id(11)), None),
        (12, None, None),
        (13, None, None),
    ] {
        choose(&mut library, &for_desktop(HERE), chosen);
        assert_eq!((watched(&library, true), watched(&library, false)), (primary, other), "{chosen}");
    }
    // One that was chosen for all desktops is watched elsewhere.
    library.placement.display_targets.inherit(&for_desktop(HERE));
    library.placement.default = wallpaper(10);
    assert_eq!(watched(&library, true), None);
}
