//! Independent tests of actual pure C2 destination/admission/mutation helpers.
//! No OS capture, real source access, persistence, renderer or native setter.
use super::{
    DirectError, LogicalTarget, ScopedDestination, admit_ticket, candidate, destinations, eligible_item, logical_target,
};
use crate::model::scoped_assignment::{
    DisplayKey, MAX_SAVED_DISPLAYS, MAX_SAVED_SPACES_PER_DISPLAY, ScopedTarget, VerifiedSpaceKey,
};
use crate::model::{
    Assignment, Availability, FileTime, Folder, Item, ItemId, ItemKind, Library, LockAssignment, MediaStorage,
    Playlist, SourceFingerprint, SourceIdentity,
};
use crate::platform::multi_display_planner::{
    CurrentSpaceObservation, DisplayObservation, Geometry, SpaceKind, SpaceObservation, TopologyObservation,
};
use proto::{DirectAssignmentTarget, DirectAssignmentTicket};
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

fn observation(
    physical: &str,
    number: u32,
    primary: bool,
    current: (&str, u64),
    spaces: &[(&str, u64)],
) -> DisplayObservation {
    DisplayObservation {
        physical_uuid: physical.to_owned(),
        display_number: number,
        primary,
        mirrored: false,
        geometry: Geometry { x: if primary { 0.0 } else { -1280.0 }, y: 0.0, width: 1280.0, height: 800.0, scale: 1.0 },
        topology: Some(TopologyObservation {
            current: CurrentSpaceObservation {
                raw_uuid: Some(current.0.to_owned()),
                space_number: current.1,
                kind: Some(SpaceKind::User),
            },
            spaces: spaces
                .iter()
                .map(|(raw, n)| SpaceObservation {
                    raw_uuid: Some((*raw).to_owned()),
                    space_number: *n,
                    kind: SpaceKind::User,
                })
                .collect(),
        }),
    }
}

fn inventory() -> Vec<DisplayObservation> {
    // Deliberately secondary-first source ordering. UI ordinals are labels.
    vec![
        observation(B, 20, false, (U, 201), &[(U, 201), (V, 202)]),
        observation(A, 10, true, (S, 101), &[(S, 101), (T, 102)]),
    ]
}

fn row(rows: &[ScopedDestination], target: &DirectAssignmentTarget) -> ScopedDestination {
    rows.iter().find(|r| r.ticket.target == *target).unwrap().clone()
}

#[test]
fn actual_direct_tickets_require_current_physical_space_and_both_revision_tokens() {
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

    // Same physical tuple after an authority discontinuity or A->B->A: the
    // old observation token is not revived. The App supplies the new digest;
    // this pure test verifies exact current-row admission, not token generation.
    observed.reverse();
    let after_aba = destinations(&lib, &observed, Some(O2), R1, false);
    assert_eq!(admit_ticket(&active.ticket, &after_aba), Err(DirectError::Changed));
    assert_eq!(admit_ticket(&inactive.ticket, &after_aba), Err(DirectError::Changed));
    assert_eq!(admit_ticket(&global.ticket, &after_aba), Ok(LogicalTarget::GlobalDefault));
    assert_eq!(admit_ticket(&replace.ticket, &after_aba), Ok(LogicalTarget::ReplaceAll));

    // Same inventory and live token, new durable assignment revision.
    let revised = destinations(&lib, &observed, Some(O1), R2, false);
    for old in &initial {
        assert_eq!(admit_ticket(&old.ticket, &revised), Err(DirectError::Changed));
    }

    // Exact cross-physical tuple mismatch, not ordinal/name or alternate case.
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
fn refused_or_runtime_only_inventory_never_generates_durable_typed_destination() {
    let lib = fixture();
    let original = inventory();
    let valid = destinations(&lib, &original, Some(O1), R1, false);
    let old = row(&valid, &target_space(A, S)).ticket;
    let check = |observed: &[DisplayObservation], token: Option<&str>| {
        let result = destinations(&lib, observed, token, R1, false);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].ticket.target, DirectAssignmentTarget::GlobalDefault);
        assert_eq!(result[1].ticket.target, DirectAssignmentTarget::ReplaceAll);
        assert_eq!(admit_ticket(&old, &result), Err(DirectError::Changed));
        assert!(
            result
                .iter()
                .all(|r| r.ticket.observation.is_none() && r.display_number.is_none() && r.space_number.is_none())
        );
    };
    check(&original, None);
    check(&original, Some("invalid"));
    check(&[], Some(O1));
    check(&[observation(A, 10, true, ("", 101), &[("", 101)])], Some(O1));
    let mut invalid = original.clone();
    invalid[1].mirrored = true;
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[1].topology = None;
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[0].display_number = 10;
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[0].physical_uuid = A.to_owned();
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[0].topology.as_mut().unwrap().spaces[1].raw_uuid = Some(S.to_owned());
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[0].topology.as_mut().unwrap().spaces[1].space_number = 101;
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[0].topology.as_mut().unwrap().current.raw_uuid = Some(T.to_owned());
    check(&invalid, Some(O1));
    invalid = original.clone();
    invalid[0].geometry.scale = f64::NAN;
    check(&invalid, Some(O1));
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
                                identity: SourceIdentity { device: 1, inode: 9, birth: None },
                                size: 1,
                                modified: FileTime { seconds: 1, nanoseconds: 1 },
                            },
                        };
                    }
                    lib.items.retain(|entry| entry.id != id(9));
                    lib.items.push(entry);
                    let expected = matches!(kind, ItemKind::Image | ItemKind::Gif)
                        && !hidden
                        && availability != Availability::Unavailable
                        && (!external || availability == Availability::Available);
                    let before = lib.clone();
                    assert_eq!(eligible_item(&lib, id(9)), expected);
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
