//! Independent synthetic C2 renderer policy oracle. Actual `LiveScope` and
//! Library model helpers only; no native capture, files, windows or setter.
use super::{LiveScope, NativePolicy, Selection};
use crate::model::scoped_assignment::{BindingOrigin, DisplayKey, ScopedTarget, VerifiedSpaceKey};
use crate::model::{
    Assignment, Availability, FileTime, Folder, Item, ItemId, ItemKind, Library, MediaStorage, Playlist,
    SourceFingerprint, SourceIdentity,
};
use serde_json::json;
use uuid::Uuid;

const A: &str = "12345678-abcd-4abc-8abc-000000000001";
const B: &str = "12345678-abcd-4abc-8abc-000000000002";
const S: &str = "12345678-abcd-4abc-8abc-000000000101";
const T: &str = "12345678-abcd-4abc-8abc-000000000102";

fn id(n: u64) -> ItemId {
    Uuid::from_u128(u128::from(n))
}

fn entry(n: u64, kind: ItemKind, availability: Availability, external: bool) -> Item {
    let mut item: Item = serde_json::from_value(json!({
        "id": id(n), "kind":kind, "title":format!("Synthetic {n}"), "path":format!("/fixture/{n}.media"),
        "added_at":"1970-01-01T00:00:00Z", "playable":true
    }))
    .unwrap();
    item.availability = availability;
    if external {
        item.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { device: 1, inode: n, birth: None },
                size: 1,
                modified: FileTime { seconds: 1, nanoseconds: 1 },
            },
        };
    }
    item
}

fn wallpaper(n: u64) -> Assignment {
    Assignment { item: Some(id(n)), ..Assignment::default() }
}

fn display(raw: &str) -> ScopedTarget {
    ScopedTarget::Display(DisplayKey::parse(raw).unwrap())
}

fn space(physical: &str, raw: &str) -> ScopedTarget {
    ScopedTarget::Space { display: DisplayKey::parse(physical).unwrap(), space: VerifiedSpaceKey::parse(raw).unwrap() }
}

fn live(physical: &str, verified: &str, raw: &str, primary: bool) -> LiveScope {
    LiveScope::verified(physical, verified, raw, primary).unwrap()
}

fn typed(lib: &mut Library, target: &ScopedTarget, assignment: Assignment, safe: Option<ItemId>) {
    lib.placement.display_targets.set_assignment(target, assignment).unwrap();
    if let Some(safe) = safe {
        lib.placement.display_targets.remember_public(target, safe, true);
    }
}

fn fixture() -> Library {
    let mut lib = Library::default();
    let private = id(80);
    lib.folders.push(Folder { id: private, name: "Synthetic sealed".into(), icon: None, locked: true, hidden: true });
    lib.items = vec![
        entry(1, ItemKind::Image, Availability::Available, false), // Global public
        entry(2, ItemKind::Gif, Availability::Available, false),   // A display
        entry(3, ItemKind::Video, Availability::Available, false), // exact legacy
        entry(4, ItemKind::Video, Availability::Available, false), // A private
        entry(5, ItemKind::Image, Availability::Available, false), // A safe history
        entry(6, ItemKind::Image, Availability::Available, false), // B display
        entry(7, ItemKind::Web, Availability::Available, false),
        entry(8, ItemKind::Image, Availability::Unavailable, false),
        entry(9, ItemKind::Video, Availability::Unavailable, true),
        entry(10, ItemKind::Image, Availability::Unknown, true),
        entry(11, ItemKind::Image, Availability::Unavailable, true), // malformed private reference
        entry(12, ItemKind::Web, Availability::Unavailable, true),   // invalid nonregular reference
        entry(13, ItemKind::Scene, Availability::Available, false),
        entry(14, ItemKind::Gif, Availability::Available, true),
        entry(15, ItemKind::Scene, Availability::Unknown, true), // invalid nonregular reference
    ];
    lib.items[3].folder = Some(private);
    lib.items[10].folder = Some(private);
    lib.placement.default = wallpaper(1);
    lib.placement.safe_default = Some(id(1));
    lib
}

#[test]
fn same_verified_space_rehomed_to_other_physical_never_borrows_typed_scope_or_safe_history() {
    let mut lib = fixture();
    let upper = S.to_ascii_uppercase();
    let a = space(A, S);
    typed(&mut lib, &display(A), wallpaper(2), None);
    typed(&mut lib, &a, wallpaper(4), Some(id(5)));
    typed(&mut lib, &display(B), wallpaper(6), None);
    lib.placement.spaces.insert(upper.clone(), wallpaper(3));

    // Separate accepted observations A -> B -> A. These are never
    // simultaneous duplicate Space observations (the planner refuses those).
    let on_a = live(A, S, &upper, true);
    let on_b = live(B, S, &upper, true);
    let on_b_secondary = live(B, S, &upper, false);
    let a_lower = live(A, S, S, true);
    let b_lower = live(B, S, S, true);
    let before = serde_json::to_vec(&lib).unwrap();
    assert!(matches!(on_a.binding(&lib).origin, BindingOrigin::VerifiedSpace(..)));
    assert_eq!(on_a.raw_space(), Some(upper.as_str()));
    assert_eq!(on_a.select(&lib, false, false), Selection::Item(id(5)));
    assert_eq!(on_a.select(&lib, true, false), Selection::Item(id(4)));
    assert!(on_a.protected(&lib, false));
    assert!(!on_a.protected(&lib, true));
    assert!(matches!(on_b.binding(&lib).origin, BindingOrigin::LegacySpace(raw) if raw == upper.as_str()));
    assert_eq!(on_b.select(&lib, false, false), Selection::Item(id(3)));
    assert_eq!(on_b_secondary.select(&lib, false, false), Selection::UnsupportedMaterial);
    assert!(!on_b.uses_typed_binding(&lib));
    // Canonical equality is sufficient for the typed pair, but historical
    // legacy selection additionally requires the literal observed spelling.
    assert_eq!(a_lower.select(&lib, false, false), Selection::Item(id(5)));
    assert!(matches!(b_lower.binding(&lib).origin, BindingOrigin::Display(_)));
    assert_eq!(b_lower.select(&lib, false, false), Selection::Item(id(6)));
    assert_eq!(on_a.select(&lib, false, false), Selection::Item(id(5)));
    assert_eq!(serde_json::to_vec(&lib).unwrap(), before);

    // Nonbinding geometry or safe-only alias preserves history; actual
    // bound-empty alias conflicts, but neither spelling can change A's typed pair.
    lib.placement
        .spaces
        .insert(S.into(), Assignment { geometry_override: Some(proto::Geometry::default()), ..Assignment::default() });
    lib.placement.safe.insert(S.into(), id(2));
    assert_eq!(on_b.select(&lib, false, false), Selection::Item(id(3)));
    assert_eq!(b_lower.select(&lib, false, false), Selection::Item(id(6)));
    lib.playlists.push(Playlist { id: id(90), name: "Synthetic empty".into(), ..Playlist::default() });
    lib.placement.spaces.get_mut(S).unwrap().playlist = Some(id(90));
    let ambiguous = serde_json::to_vec(&lib).unwrap();
    for scope in [&on_b, &b_lower] {
        assert_eq!(scope.select(&lib, false, false), Selection::Item(id(6)));
        assert!(scope.uses_typed_binding(&lib));
    }
    assert_eq!(on_a.select(&lib, false, false), Selection::Item(id(5)));
    assert_eq!(serde_json::to_vec(&lib).unwrap(), ambiguous);
    assert_eq!(lib.placement.spaces.len(), 2);
}

#[test]
fn runtime_default_and_legacy_witness_never_activate_durable_typed_or_raw_empty_scope() {
    let mut lib = fixture();
    lib.placement.default = wallpaper(4); // private Video
    lib.placement.safe_default = Some(id(1));
    typed(&mut lib, &display(A), wallpaper(2), None);
    typed(&mut lib, &space(A, S), wallpaper(6), None);
    for raw in ["", "*", S] {
        lib.placement.spaces.insert(raw.into(), wallpaper(3));
    }
    let before = serde_json::to_vec(&lib).unwrap();
    let runtime = LiveScope::runtime_default(true);
    let runtime_secondary = LiveScope::runtime_default(false);
    let legacy = LiveScope::legacy_public();
    for scope in [&runtime, &runtime_secondary, &legacy] {
        assert!(scope.verified_target().is_none());
        assert!(scope.raw_space().is_none());
        assert!(matches!(scope.binding(&lib).origin, BindingOrigin::Global));
        assert!(!scope.uses_typed_binding(&lib));
        assert!(scope.protected(&lib, false));
        assert!(!scope.protected(&lib, true));
        assert_eq!(scope.select(&lib, false, false), Selection::Item(id(1)));
    }
    assert_eq!(runtime.select(&lib, true, false), Selection::Item(id(4)));
    assert_eq!(runtime_secondary.select(&lib, true, false), Selection::UnsupportedMaterial);
    // Physical-only legacy witness is public-only regardless of UI privacy flags.
    for reveal in [false, true] {
        for unlocked in [false, true] {
            assert_eq!(legacy.select(&lib, reveal, unlocked), Selection::Item(id(1)));
        }
    }
    for (physical, verified, raw) in
        [("", S, S), (A, "*", S), (A, S, ""), (A, S, "*"), (A, S, T), ("00000000-0000-0000-0000-000000000000", S, S)]
    {
        assert!(LiveScope::verified(physical, verified, raw, true).is_none());
    }
    assert_eq!(serde_json::to_vec(&lib).unwrap(), before);
}

#[test]
fn actual_renderer_selection_respects_effective_kind_availability_and_raw_privacy_across_roles() {
    let mut lib = fixture();
    let hidden = lib.items[3].folder.unwrap();
    let target = space(A, S);
    typed(&mut lib, &target, wallpaper(2), Some(id(1)));
    for kind in [ItemKind::Image, ItemKind::Gif, ItemKind::Video, ItemKind::Scene, ItemKind::Web] {
        for availability in [Availability::Unknown, Availability::Available, Availability::Unavailable] {
            for private in [false, true] {
                lib.items[1].kind = kind;
                lib.items[1].availability = availability;
                lib.items[1].folder = private.then_some(hidden);
                let before = serde_json::to_vec(&lib).unwrap();
                for primary in [false, true] {
                    let scope = live(A, S, S, primary);
                    for reveal in [false, true] {
                        for unlocked in [false, true] {
                            // Compute independently from explicit fixture facts, not
                            // from Library.resolve/effective or supports_material.
                            let expected = if private && !reveal {
                                Selection::Item(id(1))
                            } else if availability == Availability::Unavailable {
                                Selection::Unavailable
                            } else if !primary && !matches!(kind, ItemKind::Image | ItemKind::Gif) {
                                Selection::UnsupportedMaterial
                            } else {
                                Selection::Item(id(2))
                            };
                            let actual = scope.select(&lib, reveal, unlocked);
                            assert_eq!(
                                actual, expected,
                                "{kind:?} {availability:?} private={private} primary={primary} reveal={reveal} unlocked={unlocked}"
                            );
                            let expected_item = match expected {
                                Selection::Item(item) => Some(item),
                                _ => None,
                            };
                            assert_eq!(actual.item(), expected_item);
                            assert_eq!(scope.protected(&lib, unlocked), private && !unlocked);
                        }
                    }
                }
                assert_eq!(serde_json::to_vec(&lib).unwrap(), before);
            }
        }
    }
}

#[test]
fn typed_or_secondary_legacy_playlist_binding_never_renders_frozen_cursor_or_inherits_global() {
    let mut lib = fixture();
    let list = id(91);
    lib.playlists.push(Playlist {
        id: list,
        name: "Synthetic mixed".into(),
        items: vec![id(1), id(4), id(10)],
        ..Playlist::default()
    });
    let typed_target = space(A, S);
    for cursor in [Some(id(1)), None] {
        let bound = Assignment { item: cursor, playlist: Some(list), ..Assignment::default() };
        typed(&mut lib, &typed_target, bound.clone(), None);
        lib.placement.spaces.insert(T.into(), bound.clone());
        lib.placement.default = bound;
        let before = serde_json::to_vec(&lib).unwrap();
        for primary in [false, true] {
            let scoped = live(A, S, S, primary);
            let legacy = live(B, T, T, primary);
            let global = LiveScope::runtime_default(primary);
            for reveal in [false, true] {
                for unlocked in [false, true] {
                    assert_eq!(scoped.select(&lib, reveal, unlocked), Selection::UnsupportedAssignment);
                    assert!(scoped.typed_reference_item(&lib).is_none());
                    let visible = cursor.map_or(Selection::Empty, Selection::Item);
                    assert_eq!(
                        legacy.select(&lib, reveal, unlocked),
                        if primary { visible } else { Selection::UnsupportedAssignment }
                    );
                    assert_eq!(global.select(&lib, reveal, unlocked), visible);
                    // Mixed list metadata stays protected even if raw cursor
                    // is public/empty and secondary material is unsupported.
                    for scope in [&scoped, &legacy, &global] {
                        assert_eq!(scope.protected(&lib, unlocked), !unlocked);
                    }
                }
            }
        }
        assert_eq!(serde_json::to_vec(&lib).unwrap(), before);
    }
}

#[test]
fn typed_reference_demand_is_only_actual_public_supported_regular_source_even_if_unavailable() {
    let mut lib = fixture();
    let target = space(A, S);
    for (raw, expected_primary, expected_secondary) in [
        (9, Some(id(9)), None),           // missing Video: primary eligible, secondary unsupported
        (10, Some(id(10)), Some(id(10))), // unknown Image needs later validation
        (14, Some(id(14)), Some(id(14))), // available Gif
        (8, None, None),                  // managed unavailable
        (11, None, None),                 // malformed private reference
        (12, None, None),                 // malformed external Web
        (15, None, None),                 // malformed external Scene
    ] {
        typed(&mut lib, &target, wallpaper(raw), None);
        let before = serde_json::to_vec(&lib).unwrap();
        assert_eq!(live(A, S, S, true).typed_reference_item(&lib), expected_primary);
        assert_eq!(live(A, S, S, false).typed_reference_item(&lib), expected_secondary);
        assert!(live(B, S, S, true).typed_reference_item(&lib).is_none());
        assert!(LiveScope::runtime_default(true).typed_reference_item(&lib).is_none());
        assert_eq!(serde_json::to_vec(&lib).unwrap(), before);
    }
    lib.playlists.push(Playlist {
        id: id(92),
        name: "Synthetic bound".into(),
        items: vec![id(10)],
        ..Playlist::default()
    });
    typed(&mut lib, &target, Assignment { item: Some(id(10)), playlist: Some(id(92)), ..Assignment::default() }, None);
    assert!(live(A, S, S, true).typed_reference_item(&lib).is_none());
}

#[test]
fn native_policy_is_denied_by_actual_typed_intent_even_when_unavailable_or_reset_in_same_mutation() {
    let mut lib = fixture();
    let a = space(A, S);
    let b = display(B);
    typed(&mut lib, &a, wallpaper(8), None); // Unavailable; no renderer
    typed(&mut lib, &b, wallpaper(7), None); // Web unsupported on secondary
    let current_a = live(A, S, S, true);
    let current_b = live(B, T, T, false);
    assert_eq!(current_a.select(&lib, false, false), Selection::Unavailable);
    assert_eq!(current_b.select(&lib, false, false), Selection::UnsupportedMaterial);
    for scopes in [vec![current_a.clone()], vec![current_b.clone()], vec![current_a.clone(), current_b.clone()]] {
        assert!(!NativePolicy::Ordinary.permits_ordinary(&lib, scopes.clone()));
        assert!(!NativePolicy::TypedMutation.permits_ordinary(&lib, scopes));
    }
    // Clear only A's override; B stays detached with its own desired row.
    lib.placement.display_targets.inherit(&a);
    assert!(!current_a.uses_typed_binding(&lib));
    assert_eq!(current_a.select(&lib, false, false), Selection::Item(id(1)));
    assert!(!NativePolicy::TypedMutation.permits_ordinary(&lib, [current_a.clone()]));
    // This is a policy qualifier only, never actual native setter authority.
    assert!(NativePolicy::Ordinary.permits_ordinary(&lib, [current_a.clone()]));
    assert!(!NativePolicy::Ordinary.permits_ordinary(&lib, [current_a, current_b]));
    assert_eq!(lib.placement.display_targets.assignment(&b).unwrap().item, Some(id(7)));
}
