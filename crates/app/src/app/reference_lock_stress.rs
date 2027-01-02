//! Independent actual active-origin reference demand tests. Fixtures are
//! entirely in memory: no reference file, native window or renderer access.
use super::{ReferenceScanOrigin, reference_demand};
use crate::model::{
    Assignment, Availability, DailySlot, FileTime, Item, Library, LockAssignment, MediaStorage, Playlist,
    PlaylistSchedule, SourceFingerprint, SourceIdentity,
};
use proto::ApplyTarget;
use serde_json::json;
use std::collections::HashSet;
use uuid::Uuid;

const DORMANT: &str = "12345678-abcd-4abc-8abc-000000000009";

fn id(value: u64) -> Uuid {
    Uuid::from_u128(u128::from(value))
}

fn source(value: u64, availability: Availability, external: bool) -> Item {
    let mut entry: Item = serde_json::from_value(json!({
        "id": id(value), "kind": "image", "path": format!("/fixture/{value}.png"),
        "title": format!("Synthetic {value}"), "added_at":"1970-01-01T00:00:00Z"
    }))
    .unwrap();
    if external {
        entry.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { volume: None, device: 1, inode: value, birth: None },
                size: 1,
                modified: FileTime { seconds: 1, nanoseconds: 1 },
            },
        };
    }
    entry.availability = availability;
    entry
}

fn fixture() -> Library {
    let mut lib = Library::default();
    let private = lib.create_folder("Sealed fixture".into());
    lib.set_folder_flags(private, Some(true), Some(true));
    lib.items = vec![
        source(1, Availability::Unavailable, true), // actual raw cursor, no attached layer
        source(2, Availability::Available, true),   // attached public fallback
        source(3, Availability::Unknown, true),     // on the Lock Screen only
        source(4, Availability::Unknown, true),     // dormant Space/history
        source(5, Availability::Unavailable, true), // invalid legacy private reference
        source(6, Availability::Available, false),  // attached managed media, no probe
    ];
    lib.items[4].folder = Some(private);
    lib.placement.default.item = Some(id(1));
    lib.placement.spaces.insert(DORMANT.into(), Assignment { item: Some(id(4)), ..Default::default() });
    lib
}

#[test]
fn the_lock_screen_alone_and_dormant_history_never_start_runtime_reconciliation() {
    let baseline = fixture();
    let choices = [None, Some(LockAssignment { item: id(3), time: 8.0 })];
    for lock in choices {
        for history in choices {
            let mut lib = baseline.clone();
            lib.placement.lock = lock;
            lib.placement.shortcut_lock_back = history;
            for unlocked in [false, true] {
                for auto_rotate in [false, true] {
                    let demand = reference_demand(&lib, &[], unlocked, auto_rotate, [], |_| {
                        panic!("no admitted origin may not evaluate a playlist")
                    });
                    assert!(demand.is_empty());
                    assert!(demand.runtime.is_empty());
                    assert!(demand.groups.is_empty());
                    assert!(!demand.relevant(&HashSet::from([id(1), id(3), id(4), id(5)])));
                }
            }
        }
    }
}

#[test]
fn actual_origins_recover_unavailable_raw_and_attached_only_without_hidden_scans() {
    let mut lib = fixture();
    lib.placement.shortcut_lock_back = Some(LockAssignment { item: id(4), time: 0.0 });
    let never_calendar = |_| panic!("no calendar was admitted");
    let global = [ApplyTarget::Default];
    let actual = reference_demand(&lib, &global, false, false, [id(2), id(6), id(2)], never_calendar);
    assert_eq!(actual.active, vec![id(2), id(1)]);
    assert_eq!(actual.runtime, HashSet::from([id(1), id(2), id(6)]));
    assert!(actual.groups.is_empty());
    assert!(actual.relevant(&HashSet::from([id(1)])));
    assert!(actual.relevant(&HashSet::from([id(6)])), "attached managed updates also reconcile");
    assert!(!actual.relevant(&HashSet::from([id(3), id(4), id(5)])));

    // macOS shows the one of the Lock Screen too, unless it is private.
    lib.placement.lock = Some(LockAssignment { item: id(3), time: 0.0 });
    let locked = reference_demand(&lib, &global, false, false, [id(2), id(6)], never_calendar);
    assert_eq!(locked.active, vec![id(2), id(3), id(1)]);
    assert!(locked.relevant(&HashSet::from([id(3)])));
    lib.placement.lock = Some(LockAssignment { item: id(5), time: 0.0 });
    let sealed = reference_demand(&lib, &global, true, false, [id(2), id(6)], never_calendar);
    assert!(!sealed.relevant(&HashSet::from([id(5)])));
    lib.placement.lock = None;

    // A formerly dormant Space is legitimate once explicitly admitted.
    // Its activation does not imply a hidden, separate Global timer.
    let admitted = [ApplyTarget::Space { space: DORMANT.into() }];
    let independent = reference_demand(&lib, &admitted, false, true, [], never_calendar);
    assert_eq!(independent.active, vec![id(4)]);
    assert_eq!(independent.runtime, HashSet::from([id(4)]));
    assert!(independent.groups.is_empty());
    assert!(!independent.relevant(&HashSet::from([id(1), id(3)])));

    // Whole-library rotation is permitted only for an actually active
    // unbound Global origin, where public references are real candidates.
    let rotating = reference_demand(&lib, &global, false, true, [], never_calendar);
    assert_eq!(rotating.active, vec![id(1)]);
    assert_eq!(rotating.groups.len(), 1);
    assert_eq!(
        rotating.groups.get(&ReferenceScanOrigin::Global).map(Vec::as_slice),
        Some([id(1), id(2), id(3), id(4)].as_slice())
    );
    assert!(!rotating.relevant(&HashSet::from([id(5), id(6)])));
}

#[test]
fn admitted_shared_playlist_scan_respects_seal_schedule_and_exact_runtime_cursor() {
    let mut lib = fixture();
    let list = id(90);
    lib.playlists.push(Playlist {
        id: list,
        name: "Synthetic mixed list".into(),
        items: vec![id(1), id(2), id(3), id(5), id(6)],
        ..Playlist::default()
    });
    lib.placement.default.playlist = Some(list);
    // Duplicate admitted origins cannot duplicate probes or scan groups.
    let targets = [ApplyTarget::Default, ApplyTarget::Default];
    let no_calendar = |_| panic!("timer / sealed / disabled must not evaluate a scheduled member");
    let live = [id(2), id(6)];
    let sealed = reference_demand(&lib, &targets, false, true, live, no_calendar);
    assert_eq!(sealed.active, vec![id(2)]);
    assert_eq!(sealed.runtime, HashSet::from([id(1), id(2), id(6)]));
    assert!(sealed.groups.is_empty());
    assert!(!sealed.relevant(&HashSet::from([id(3), id(4), id(5)])));

    let open = reference_demand(&lib, &targets, true, true, live, no_calendar);
    assert_eq!(open.active, vec![id(2), id(1)]);
    assert_eq!(open.groups.len(), 1);
    assert_eq!(
        open.groups.get(&ReferenceScanOrigin::Playlist(list)).map(Vec::as_slice),
        Some([id(1), id(2), id(3)].as_slice())
    );
    assert!(open.relevant(&HashSet::from([id(3)])));
    assert!(!open.relevant(&HashSet::from([id(4), id(5)])));

    let calendar_schedules = [
        PlaylistSchedule::Daily { slots: vec![DailySlot { id: id(91), start_minute: 0, item: id(3) }] },
        PlaylistSchedule::Weekly { days: [Some(id(3)); 7] },
    ];
    for schedule in calendar_schedules {
        lib.playlist_mut(list).unwrap().schedule = schedule;
        // Calendar mode checks exactly the selected member plus raw/attached;
        // it does not scan every item just because an active list exists.
        let calendar = reference_demand(&lib, &targets, true, true, live, |requested| {
            assert_eq!(requested, list);
            Some(id(3))
        });
        assert_eq!(calendar.active, vec![id(2), id(1), id(3)]);
        assert!(calendar.groups.is_empty());
        assert!(!calendar.relevant(&HashSet::from([id(4), id(5)])));
        let locked = reference_demand(&lib, &targets, false, true, live, no_calendar);
        assert_eq!(locked.active, vec![id(2)]);
        assert!(locked.groups.is_empty());
    }
    for (schedule, enabled) in [(PlaylistSchedule::Manual, true), (PlaylistSchedule::Timer, false)] {
        let playlist = lib.playlist_mut(list).unwrap();
        playlist.schedule = schedule;
        playlist.auto_rotate = enabled;
        let idle = reference_demand(&lib, &targets, true, true, live, no_calendar);
        assert_eq!(idle.active, vec![id(2), id(1)]);
        assert!(idle.groups.is_empty(), "a bound list never falls through to the Global scan");
        assert!(!idle.relevant(&HashSet::from([id(3), id(4), id(5)])));
    }
}
