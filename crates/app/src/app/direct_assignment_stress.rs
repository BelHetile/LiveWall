use super::{
    DirectError, LogicalTarget, ScopedDestination, admit_ticket, candidate, destinations, eligible_item,
    logical_target, replace_own,
};
use crate::model::scoped_assignment::{
    DisplayKey, MAX_SAVED_DISPLAYS, MAX_SAVED_SPACES_PER_DISPLAY, ScopedTarget, VerifiedSpaceKey, VerifiedTarget,
};
use crate::model::{
    Assignment, Availability, FileTime, Folder, Item, ItemId, ItemKind, Library, LockAssignment, MediaStorage,
    Playlist, SourceFingerprint, SourceIdentity,
};
use crate::platform::multi_display::{DisplayObservation, Geometry, SpaceObservation, TopologyObservation};
use crate::platform::spaces::SpaceKind;
use proto::{ApplyTarget, DirectAssignmentTarget, DirectAssignmentTicket};
use serde_json::json;
use uuid::Uuid;

const A: &str = "12345678-abcd-4abc-8abc-000000000001";
const B: &str = "12345678-abcd-4abc-8abc-000000000002";
const S: &str = "12345678-abcd-4abc-8abc-000000000101";
const T: &str = "12345678-abcd-4abc-8abc-000000000102";
const U: &str = "12345678-abcd-4abc-8abc-000000000103";
const V: &str = "12345678-abcd-4abc-8abc-000000000104";
const R1: &str = "12345678-abcd-4abc-8abc-000000000901";
const R2: &str = "12345678-abcd-4abc-8abc-000000000902";
const O1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const O2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn id(n: u128) -> ItemId {
    Uuid::from_u128(n)
}

fn item(n: u128, kind: ItemKind, availability: Availability) -> Item {
    let mut entry: Item = serde_json::from_value(json!({
        "id":id(n), "kind":kind, "title":format!("Fixture source {n}"),
        "path":format!("/fixture/independent/{n}.media"), "added_at":"2024-01-01T00:00:00Z"
    }))
    .unwrap();
    entry.availability = availability;
    entry
}

fn wallpaper(n: u128) -> Assignment {
    Assignment { item: Some(id(n)), ..Assignment::default() }
}

fn display(raw: &str) -> ScopedTarget {
    ScopedTarget::Display(DisplayKey::parse(raw).unwrap())
}

fn space(physical: &str, raw: &str) -> ScopedTarget {
    ScopedTarget::Space { display: DisplayKey::parse(physical).unwrap(), space: VerifiedSpaceKey::parse(raw).unwrap() }
}

fn target_display(raw: &str) -> DirectAssignmentTarget {
    DirectAssignmentTarget::Display { display: raw.to_owned() }
}

fn target_space(physical: &str, raw: &str) -> DirectAssignmentTarget {
    DirectAssignmentTarget::DisplaySpace { display: physical.to_owned(), space: raw.to_owned() }
}

fn typed(lib: &mut Library, target: &ScopedTarget, assignment: Assignment) {
    lib.placement.display_targets.set_assignment(target, assignment).unwrap();
    lib.placement.display_targets.remember_public(target, id(1), true);
}

fn fixture() -> Library {
    let mut lib = Library::default();
    lib.folders.push(Folder {
        id: id(80),
        name: "Synthetic sealed folder".to_owned(),
        icon: None,
        locked: true,
        hidden: true,
    });
    lib.items = vec![
        item(1, ItemKind::Image, Availability::Available),
        item(2, ItemKind::Gif, Availability::Available),
        item(3, ItemKind::Video, Availability::Available),
        item(4, ItemKind::Image, Availability::Available),
        item(5, ItemKind::Image, Availability::Unavailable),
        item(6, ItemKind::Image, Availability::Unknown),
    ];
    lib.items[3].folder = Some(id(80));
    lib.playlists.push(Playlist {
        id: id(90),
        name: "Synthetic mixed playlist".to_owned(),
        items: vec![id(1), id(4)],
        ..Playlist::default()
    });
    lib.placement.default = wallpaper(1);
    lib.placement.safe_default = Some(id(1));
    lib
}

fn observation(physical: &str, number: u32, primary: bool, current: u64, spaces: &[(&str, u64)]) -> DisplayObservation {
    DisplayObservation {
        physical_uuid: DisplayKey::parse(physical).unwrap(),
        display_number: number,
        primary,
        geometry: Geometry { x: if primary { 0.0 } else { -1280.0 }, y: 0.0, width: 1280.0, height: 800.0, scale: 1.0 },
        topology: Some(TopologyObservation {
            current,
            spaces: spaces
                .iter()
                .map(|(raw, n)| SpaceObservation {
                    raw_uuid: (*raw).to_owned(),
                    space_number: *n,
                    kind: SpaceKind::User,
                })
                .collect(),
        }),
    }
}

fn inventory() -> Vec<DisplayObservation> {
    // The primary display is numbered first, whatever its place in the list.
    vec![observation(B, 20, false, 201, &[(U, 201), (V, 202)]), observation(A, 10, true, 101, &[(S, 101), (T, 102)])]
}

fn row(rows: &[ScopedDestination], target: &DirectAssignmentTarget) -> ScopedDestination {
    rows.iter().find(|r| r.ticket.target == *target).unwrap().clone()
}

#[test]
fn a_choice_counts_only_for_the_displays_and_the_library_it_was_made_with() {
    let lib = fixture();
    let mut observed = inventory();
    let initial = destinations(&lib, &observed, Some(O1), R1, false);
    assert_eq!(initial.len(), 8);
    let global = row(&initial, &DirectAssignmentTarget::GlobalDefault);
    let replace = row(&initial, &DirectAssignmentTarget::ReplaceAll);
    let active = row(&initial, &target_space(A, S));
    let inactive = row(&initial, &target_space(A, T));
    let other = row(&initial, &target_space(B, U));
    assert_eq!(
        (active.display_number, active.space_number, active.primary, active.active),
        (Some(1), Some(1), true, true)
    );
    assert_eq!(
        (inactive.display_number, inactive.space_number, inactive.primary, inactive.active),
        (Some(1), Some(2), true, false)
    );
    assert_eq!(
        (other.display_number, other.space_number, other.primary, other.active),
        (Some(2), Some(1), false, true)
    );
    assert_eq!(global.ticket.observation, None);
    assert_eq!(replace.ticket.observation, None);
    for dest in &initial {
        assert_eq!(
            admit_ticket(&dest.ticket, &initial),
            logical_target(&dest.ticket.target).ok_or(DirectError::Changed)
        );
    }

    // The displays look the same, but something has happened in between.
    observed.reverse();
    let after_aba = destinations(&lib, &observed, Some(O2), R1, false);
    assert_eq!(admit_ticket(&active.ticket, &after_aba), Err(DirectError::Changed));
    assert_eq!(admit_ticket(&inactive.ticket, &after_aba), Err(DirectError::Changed));
    assert_eq!(admit_ticket(&global.ticket, &after_aba), Ok(LogicalTarget::GlobalDefault));
    assert_eq!(admit_ticket(&replace.ticket, &after_aba), Ok(LogicalTarget::ReplaceAll));

    // The same displays, another choice was saved meanwhile.
    let revised = destinations(&lib, &observed, Some(O1), R2, false);
    for old in &initial {
        assert_eq!(admit_ticket(&old.ticket, &revised), Err(DirectError::Changed));
    }

    // A desktop of another display, another spelling, no desktop at all.
    for target in [
        target_space(B, S),
        target_space(A, V),
        target_display(&A.to_ascii_uppercase()),
        target_space(A, &T.to_ascii_uppercase()),
        target_space(A, ""),
        target_display("*"),
    ] {
        let rejected = DirectAssignmentTicket { target, ..active.ticket.clone() };
        assert_eq!(admit_ticket(&rejected, &initial), Err(DirectError::Changed));
    }
    let missing_observation = DirectAssignmentTicket { observation: None, ..active.ticket.clone() };
    assert_eq!(admit_ticket(&missing_observation, &initial), Err(DirectError::Changed));
    let alien_observation = DirectAssignmentTicket { observation: Some(O1.to_owned()), ..global.ticket.clone() };
    assert_eq!(admit_ticket(&alien_observation, &initial), Err(DirectError::Changed));
}

#[test]
fn without_a_reading_only_the_choices_for_all_desktops_are_left() {
    let lib = fixture();
    let observed = inventory();
    let old = row(&destinations(&lib, &observed, Some(O1), R1, false), &target_space(A, S)).ticket;
    for (displays, token) in [(&observed[..], None), (&observed[..], Some("invalid")), (&[], Some(O1))] {
        let rows = destinations(&lib, displays, token, R1, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].ticket.target, DirectAssignmentTarget::GlobalDefault);
        assert_eq!(rows[1].ticket.target, DirectAssignmentTarget::ReplaceAll);
        assert_eq!(admit_ticket(&old, &rows), Err(DirectError::Changed));
        assert!(rows.iter().all(|row| {
            row.ticket.observation.is_none() && row.display_number.is_none() && row.space_number.is_none()
        }));
    }
}

#[test]
fn a_display_can_be_chosen_even_if_its_desktops_have_no_names() {
    let lib = fixture();
    let chosen = |display: DisplayObservation| -> Vec<_> {
        destinations(&lib, &[display], Some(O1), R1, false)
            .into_iter()
            .filter(|row| row.display_number.is_some())
            .map(|row| (row.ticket.target, row.space_number, row.active))
            .collect()
    };
    // A new Mac has one desktop, and it has no name.
    let first = observation(A, 10, true, 101, &[("", 101)]);
    assert_eq!(chosen(first.clone()), [(target_display(A), None, true)]);
    // A second one is Desktop 2, as Mission Control calls it.
    let both = observation(A, 10, true, 102, &[("", 101), (S, 102)]);
    assert_eq!(chosen(both), [(target_display(A), None, true), (target_space(A, S), Some(2), true)]);
    let unknown = DisplayObservation { topology: None, ..first };
    assert_eq!(chosen(unknown), [(target_display(A), None, true)]);
    // A full-screen app is not a desktop and does not count.
    let mut app = observation(A, 10, true, 103, &[(S, 101), (U, 103), (T, 102)]);
    app.topology.as_mut().unwrap().spaces[1].kind = SpaceKind::Fullscreen;
    assert_eq!(
        chosen(app),
        [(target_display(A), None, true), (target_space(A, S), Some(1), false), (target_space(A, T), Some(2), false)]
    );
}
#[test]
fn sealed_direct_projection_and_mutation_redact_hidden_bindings_and_mixed_lists() {
    let mut lib = fixture();
    let hidden = space(A, S);
    let mixed = display(B);
    typed(&mut lib, &hidden, wallpaper(4));
    typed(&mut lib, &mixed, Assignment { item: Some(id(1)), playlist: Some(id(90)), ..Assignment::default() });
    lib.placement.default = wallpaper(4);
    let before = lib.clone();
    let observed = inventory();
    let locked = destinations(&lib, &observed, Some(O1), R1, false);
    let unlocked = destinations(&lib, &observed, Some(O1), R1, true);
    for target in [target_space(A, S), target_display(B), DirectAssignmentTarget::GlobalDefault] {
        assert!(!row(&locked, &target).has_override);
        assert!(row(&unlocked, &target).has_override);
    }
    // Hidden bindings are projected like absent ones; no names, source paths,
    // UUIDs, counts or mixed-list details occur in either destination payload.
    let mut empty = lib.clone();
    empty.placement.display_targets.inherit(&hidden);
    empty.placement.display_targets.inherit(&mixed);
    empty.placement.default = Assignment::default();
    assert_eq!(locked, destinations(&empty, &observed, Some(O1), R1, false));
    for projected in [locked, unlocked] {
        let raw = serde_json::to_string(&projected).unwrap();
        for secret in [
            id(4).to_string(),
            id(90).to_string(),
            "Synthetic sealed folder".to_owned(),
            "Synthetic mixed playlist".to_owned(),
            "/fixture/independent/".to_owned(),
            "Fixture source 4".to_owned(),
        ] {
            assert!(!raw.contains(&secret));
        }
    }

    for target in [
        LogicalTarget::Typed(hidden),
        LogicalTarget::Typed(mixed),
        LogicalTarget::GlobalDefault,
        LogicalTarget::ReplaceAll,
    ] {
        let replace = matches!(target, LogicalTarget::ReplaceAll);
        assert_eq!(candidate(&lib, &target, Some(id(2)), false, replace), Err(DirectError::Unavailable));
        assert_eq!(candidate(&lib, &target, None, false, replace), Err(DirectError::Unavailable));
        // Even explicitly unlocked, direct assignment admits public image/GIF
        // only; a private source never becomes a new typed/public destination.
        assert_eq!(candidate(&lib, &target, Some(id(4)), true, replace), Err(DirectError::Unavailable));
    }
    assert_eq!(lib, before);
}

#[test]
fn global_preserves_all_existing_overrides_and_replace_all_requires_exact_consent() {
    let mut lib = fixture();
    let dormant = display(B);
    let active = space(A, S);
    let geometry = proto::Geometry::default();
    typed(
        &mut lib,
        &dormant,
        Assignment { item: Some(id(4)), geometry_override: Some(geometry), ..Assignment::default() },
    );
    typed(&mut lib, &active, wallpaper(2));
    lib.placement.spaces.insert(
        U.to_owned(),
        Assignment { item: Some(id(4)), geometry_override: Some(geometry), ..Assignment::default() },
    );
    lib.placement.safe.insert(U.to_owned(), id(1));
    lib.placement.lock = Some(LockAssignment { item: id(4), time: 1.0 });
    lib.placement.shortcut_lock_back = lib.placement.lock;
    lib.placement.shortcut_back = Some(id(2));
    let before = lib.clone();

    let global = candidate(&lib, &LogicalTarget::GlobalDefault, Some(id(2)), false, false).unwrap();
    assert_eq!(global.placement.default.item, Some(id(2)));
    assert_eq!(global.placement.safe_default, Some(id(2)));
    assert_eq!(global.placement.shortcut_back, None);
    assert_eq!(global.placement.spaces, lib.placement.spaces);
    assert_eq!(global.placement.display_targets, lib.placement.display_targets);
    assert_eq!(global.placement.safe, lib.placement.safe);
    assert_eq!(global.placement.lock, lib.placement.lock);
    assert_eq!(global.placement.shortcut_lock_back, lib.placement.shortcut_lock_back);
    assert_eq!(global.items, lib.items);
    assert_eq!(global.playlists, lib.playlists);

    assert_eq!(candidate(&lib, &LogicalTarget::GlobalDefault, Some(id(2)), true, true), Err(DirectError::Confirmation));
    assert_eq!(candidate(&lib, &LogicalTarget::ReplaceAll, Some(id(2)), true, false), Err(DirectError::Confirmation));
    assert_eq!(candidate(&lib, &LogicalTarget::ReplaceAll, Some(id(2)), false, true), Err(DirectError::Unavailable));
    assert_eq!(candidate(&lib, &LogicalTarget::ReplaceAll, None, true, true), Err(DirectError::Unavailable));

    let replaced = candidate(&lib, &LogicalTarget::ReplaceAll, Some(id(2)), true, true).unwrap();
    assert_eq!(replaced.placement.default.item, Some(id(2)));
    assert!(replaced.placement.display_targets.assignments().all(|a| a.item.is_none() && a.playlist.is_none()));
    assert!(replaced.placement.spaces.values().all(|a| a.item.is_none() && a.playlist.is_none()));
    assert_eq!(replaced.placement.spaces[U].geometry_override, Some(geometry));
    assert_eq!(replaced.placement.display_targets.assignment(&dormant).unwrap().geometry_override, Some(geometry));
    assert_eq!(replaced.placement.safe, lib.placement.safe);
    assert_eq!(replaced.placement.lock, lib.placement.lock);
    assert_eq!(replaced.placement.shortcut_lock_back, lib.placement.shortcut_lock_back);
    assert_eq!(lib, before);
}

#[test]
fn direct_candidate_eligibility_checks_actual_kind_availability_visibility_and_reference_support() {
    let mut lib = fixture();
    let target = LogicalTarget::Typed(space(A, S));
    for kind in [ItemKind::Image, ItemKind::Gif, ItemKind::Video, ItemKind::Scene, ItemKind::Web] {
        for availability in [Availability::Unknown, Availability::Available, Availability::Unavailable] {
            for external in [false, true] {
                for hidden in [false, true] {
                    let mut entry = item(9, kind, availability);
                    entry.folder = hidden.then_some(id(80));
                    if external {
                        entry.storage = MediaStorage::ExternalReference {
                            fingerprint: SourceFingerprint {
                                identity: SourceIdentity { volume: None, device: 1, inode: 9, birth: None },
                                size: 1,
                                modified: FileTime { seconds: 1, nanoseconds: 1 },
                            },
                        };
                    }
                    lib.items.retain(|entry| entry.id != id(9));
                    lib.items.push(entry);
                    let linked = kind.supports_reference() && availability == Availability::Available;
                    let eligible = !hidden && availability != Availability::Unavailable && (!external || linked);
                    let expected = eligible && matches!(kind, ItemKind::Image | ItemKind::Gif);
                    let before = lib.clone();
                    assert_eq!(eligible_item(&lib, id(9)), eligible);
                    let everywhere = candidate(&lib, &LogicalTarget::ReplaceAll, Some(id(9)), true, true);
                    assert_eq!(
                        everywhere.map(|next| next.placement.default.item).ok(),
                        eligible.then_some(Some(id(9)))
                    );
                    for unlocked in [false, true] {
                        let outcome = candidate(&lib, &target, Some(id(9)), unlocked, false);
                        if expected {
                            let next = outcome.unwrap();
                            let LogicalTarget::Typed(ref scope) = target else { unreachable!() };
                            assert_eq!(next.placement.display_targets.assignment(scope).unwrap().item, Some(id(9)));
                            assert_eq!(next.placement.default, lib.placement.default);
                        } else {
                            assert_eq!(outcome, Err(DirectError::Unavailable));
                        }
                    }
                    assert_eq!(lib, before);
                }
            }
        }
    }
    assert!(!eligible_item(&lib, id(999)));
    assert_eq!(candidate(&lib, &target, Some(id(999)), true, false), Err(DirectError::Unavailable));
}

#[test]
fn a_choice_for_the_primary_display_replaces_what_it_was_given_as_another_one() {
    let primary = DisplayKey::parse(A).unwrap();
    let desktop = VerifiedSpaceKey::parse(S).unwrap();
    let shown = |lib: &Library| {
        let here = VerifiedTarget { display: &primary, space: Some(&desktop), raw_space: Some(desktop.as_str()) };
        lib.raw_scoped_binding(Some(here)).assignment.item
    };
    for (target, everywhere, kept, now) in [
        (ApplyTarget::Default, false, [false, true], 2),
        (ApplyTarget::Space { space: S.to_owned() }, false, [true, false], 3),
        (ApplyTarget::Default, true, [false, false], 3),
        // The first desktop has no name, but what is chosen for it counts more than the wallpaper of its display anyway.
        (ApplyTarget::Space { space: String::new() }, false, [true, true], 2),
    ] {
        let mut lib = fixture();
        for own in [display(A), space(A, S), display(B), space(B, T)] {
            typed(&mut lib, &own, wallpaper(2));
        }
        match &target {
            ApplyTarget::Default => lib.placement.default = wallpaper(3),
            ApplyTarget::Space { space } => _ = lib.placement.spaces.insert(space.clone(), wallpaper(3)),
        }
        assert_eq!(shown(&lib), Some(id(2)));
        replace_own(&mut lib, &primary, &target, everywhere);
        assert_eq!(shown(&lib), Some(id(now)), "{target:?} {everywhere}");
        let bound = |own: ScopedTarget| {
            lib.placement.display_targets.assignment(&own).is_some_and(|assignment| assignment.item.is_some())
        };
        assert_eq!([bound(display(A)), bound(space(A, S))], kept, "{target:?} {everywhere}");
        assert!(bound(display(B)) && bound(space(B, T)), "the others keep theirs");
    }
}

#[test]
fn capacity_refusal_preserves_detached_assignments_and_exact_reset_is_local() {
    let mut lib = fixture();
    let displays: Vec<_> =
        (0..MAX_SAVED_DISPLAYS).map(|n| display(&id(1_000 + u128::try_from(n).unwrap()).to_string())).collect();
    for target in &displays {
        typed(&mut lib, target, wallpaper(1));
    }
    let extra = LogicalTarget::Typed(display(A));
    let before = lib.clone();
    assert_eq!(candidate(&lib, &extra, Some(id(2)), true, false), Err(DirectError::Capacity));
    assert_eq!(lib, before);
    let existing = LogicalTarget::Typed(displays[0].clone());
    let changed = candidate(&lib, &existing, Some(id(2)), true, false).unwrap();
    for (index, target) in displays.iter().enumerate() {
        let expected = if index == 0 { id(2) } else { id(1) };
        assert_eq!(changed.placement.display_targets.assignment(target).unwrap().item, Some(expected));
    }
    let reset = candidate(&changed, &existing, None, true, false).unwrap();
    assert!(
        reset
            .placement
            .display_targets
            .assignment(&displays[0])
            .is_none_or(|a| a.item.is_none() && a.playlist.is_none())
    );
    for other in displays.iter().skip(1) {
        assert_eq!(
            reset.placement.display_targets.assignment(other),
            changed.placement.display_targets.assignment(other)
        );
    }
    assert_eq!(reset.placement.default, lib.placement.default);

    // Independent per-physical Space bound, not an eviction of older history.
    let mut lib = fixture();
    for n in 0..MAX_SAVED_SPACES_PER_DISPLAY {
        typed(&mut lib, &space(A, &id(2_000 + u128::try_from(n).unwrap()).to_string()), wallpaper(1));
    }
    let before = lib.clone();
    assert_eq!(
        candidate(&lib, &LogicalTarget::Typed(space(A, S)), Some(id(2)), true, false),
        Err(DirectError::Capacity)
    );
    assert_eq!(lib, before);
}
