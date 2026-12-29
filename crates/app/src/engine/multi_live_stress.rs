//! Independent synthetic binding-lifecycle tests for the actual `MultiLive`
//! planner consumer. No `AppKit` windows, native capture, pin or setter.
use super::{Capture, Display, LiveMode, MultiLive, NativeGate, SharedDisplayInventory, SinglePhysicalDisplay, plan};
use crate::engine::desktop::{Mode, Target};
use crate::model::ItemKind;
use crate::platform::multi_display::NativeRefusal;
use crate::platform::spaces::SurfaceKey;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

fn uuid(n: u64) -> String {
    format!("12345678-abcd-4abc-8abc-{n:012x}")
}

fn physical(n: u64, primary: bool, upper: bool, current: u64) -> plan::DisplayObservation {
    let raw = |n| {
        let raw = uuid(n);
        if upper { raw.to_ascii_uppercase() } else { raw }
    };
    let first = n * 100 + 1;
    let second = n * 100 + 2;
    plan::DisplayObservation {
        physical_uuid: uuid(n),
        display_number: u32::try_from(n + 20).unwrap(),
        primary,
        mirrored: false,
        geometry: plan::Geometry {
            x: if n == 1 { 0.0 } else { -1920.0 },
            y: if n == 1 { -30.0 } else { 40.0 },
            width: if n == 1 { 1512.0 } else { 1920.0 },
            height: if n == 1 { 982.0 } else { 1080.0 },
            scale: if n == 1 { 2.0 } else { 1.0 },
        },
        topology: Some(plan::TopologyObservation {
            current: plan::CurrentSpaceObservation {
                raw_uuid: Some(raw(current)),
                space_number: current,
                kind: Some(plan::SpaceKind::User),
            },
            spaces: [first, second]
                .into_iter()
                .map(|number| plan::SpaceObservation {
                    raw_uuid: Some(raw(number)),
                    space_number: number,
                    kind: plan::SpaceKind::User,
                })
                .collect(),
        }),
    }
}

fn screen(display: &plan::DisplayObservation) -> Display {
    let g = display.geometry;
    Display {
        uuid: display.physical_uuid.clone(),
        id: display.display_number,
        frame: CGRect::new(CGPoint::new(g.x, g.y), CGSize::new(g.width, g.height)),
        scale: g.scale,
    }
}

fn witness(display: &plan::DisplayObservation) -> SinglePhysicalDisplay {
    SinglePhysicalDisplay {
        display: plan::DisplayKey::parse(&display.physical_uuid).unwrap(),
        display_number: display.display_number,
        geometry: display.geometry,
    }
}

fn capture(epoch: u64, displays: Vec<plan::DisplayObservation>) -> Capture {
    let single = (displays.len() == 1).then(|| witness(&displays[0]));
    Capture {
        epoch: plan::ObservationEpoch::new(epoch),
        displays,
        refusal: None,
        // This is a pure fixture, not a native-authorized UI revision.
        revision: None,
        single_physical_display: single,
    }
}

fn bindings(live: &MultiLive) -> BTreeMap<String, SurfaceKey> {
    live.candidates()
        .map(|candidate| (candidate.instance.spec.key.display.as_str().to_owned(), candidate.key()))
        .collect()
}

#[test]
fn full_primary_role_swap_retires_both_old_bindings_before_any_fresh_attach() {
    let mut live = MultiLive::default();
    let mut prior = HashSet::new();
    for step in 0..64_u64 {
        let primary_a = step.is_multiple_of(2);
        let displays = vec![physical(1, primary_a, false, 101), physical(2, !primary_a, false, 201)];
        let primary = screen(&displays[usize::from(!primary_a)]);
        let capture = capture(1, displays);
        let old = bindings(&live);
        let changed = live.accept(&capture, &primary);
        assert_eq!(live.mode(), LiveMode::VerifiedMultiple);
        assert!(!live.native_single());
        assert!(live.native_gate().is_none());
        let current = bindings(&live);
        assert_eq!(current.len(), 2);
        for (physical, old_key) in old {
            let new_key = current.get(&physical).unwrap();
            assert_ne!(old_key, *new_key, "primary role is part of render binding");
            assert_eq!(
                old_key.live.as_ref().unwrap().1,
                new_key.live.as_ref().unwrap().1,
                "canonical planner generation may stay unchanged on role-only swap"
            );
            assert!(live.retire_before_install(&old_key, changed));
            assert!(live.candidate(&old_key).is_none());
            assert!(!live.can_install(&old_key, true));
            assert!(prior.insert(old_key));
        }
        // Model the engine's exact two-phase retire-before-install call order.
        // All outgoing primary-only backing objects are retired at this point,
        // including their pending/waiting/transition layers (native teardown
        // itself remains separate manual/runtime coverage).
        for key in current.values() {
            assert!(!prior.contains(key));
            assert!(!live.can_install(key, false), "cached candidate is not installation permission");
            assert!(live.can_install(key, true));
            let binding = live.candidate(key).unwrap();
            for kind in [ItemKind::Video, ItemKind::Scene, ItemKind::Web] {
                assert_eq!(binding.accepts(kind), binding.primary);
            }
            for kind in [ItemKind::Image, ItemKind::Gif] {
                assert!(binding.accepts(kind));
            }
        }
        let repeat = live.accept(&capture, &primary);
        assert_eq!(bindings(&live), current, "unchanged snapshot cannot churn bindings");
        assert!(current.values().all(|key| !live.retire_before_install(key, repeat)));
        for key in &prior {
            assert!(live.retire_before_install(key, repeat));
            assert!(!live.can_install(key, true));
        }
    }
}

#[test]
fn exact_raw_change_and_positive_authority_loss_reject_old_bindings_even_after_aba() {
    let first = physical(1, true, false, 101);
    let primary = screen(&first);
    let mut live = MultiLive::default();
    let initial = capture(1, vec![first.clone()]);
    let _ = live.accept(&initial, &primary);
    assert!(live.native_single()); // typed capability, not a native setter receipt
    assert!(live.native_gate().is_none(), "fixture deliberately lacks native revision");
    let a = bindings(&live).into_values().next().unwrap();
    let upper = physical(1, true, true, 101);
    let _ = live.accept(&capture(1, vec![upper]), &primary);
    let b = bindings(&live).into_values().next().unwrap();
    assert_ne!(a, b);
    assert_eq!(a.live.as_ref().unwrap().1, b.live.as_ref().unwrap().1);
    assert!(!live.can_install(&a, true));
    let _ = live.accept(&initial, &primary);
    let second_a = bindings(&live).into_values().next().unwrap();
    assert_ne!(a, second_a);
    assert_ne!(b, second_a);
    assert!(!live.can_install(&a, true) && !live.can_install(&b, true));
    let _ = live.invalidate();
    assert_eq!(live.mode(), LiveMode::Unverified);
    assert!(!live.native_single());
    assert!(live.retire_before_install(&second_a, true));
    let unknown = Capture {
        epoch: None,
        displays: Vec::new(),
        refusal: Some(NativeRefusal::LockUnverified),
        revision: None,
        single_physical_display: Some(witness(&first)),
    };
    let _ = live.accept(&unknown, &primary);
    assert_eq!(live.mode(), LiveMode::Unverified, "positive authority may not fall back to physical-only");
    let _ = live.accept(&initial, &primary);
    assert!(bindings(&live).is_empty(), "previous epoch is refused even if shape identical");
    let _ = live.accept(&capture(2, vec![first]), &primary);
    let newest = bindings(&live).into_values().next().unwrap();
    assert!(live.can_install(&newest, true));
    for key in [&a, &b, &second_a] {
        assert!(live.retire_before_install(key, false));
        assert!(!live.can_install(key, true));
    }
}

#[test]
fn ordinary_native_target_predicate_requires_exact_verified_single_active_or_per_space_identity() {
    let only = physical(1, true, false, 101);
    let good = capture(1, vec![only.clone()]);
    let gate = |expected| NativeGate { shared: Rc::new(SharedDisplayInventory::default()), expected };
    let native = gate(good.clone());
    let current = Target { display_id: 21, space: uuid(101) };
    let inactive = Target { display_id: 21, space: uuid(102) };
    assert!(native.target(&current, Mode::Screen));
    assert!(native.target(&current, Mode::PerSpace));
    assert!(!native.target(&inactive, Mode::Screen));
    assert!(native.target(&inactive, Mode::PerSpace));
    for invalid in [
        Target { display_id: 22, space: uuid(101) },
        Target { display_id: 21, space: String::new() },
        Target { display_id: 21, space: "*".into() },
        Target { display_id: 21, space: uuid(101).to_ascii_uppercase() },
        Target { display_id: 21, space: uuid(999) },
    ] {
        assert!(!native.target(&invalid, Mode::Screen));
        assert!(!native.target(&invalid, Mode::PerSpace));
    }
    let mut unknown = good.clone();
    unknown.epoch = None;
    assert!(!gate(unknown).target(&current, Mode::Screen));
    let multi = capture(1, vec![only.clone(), physical(2, false, false, 201)]);
    assert!(!gate(multi).target(&current, Mode::PerSpace));
    let mut fullscreen = only;
    let topology = fullscreen.topology.as_mut().unwrap();
    topology.current.kind = Some(plan::SpaceKind::Fullscreen);
    topology.spaces[0].kind = plan::SpaceKind::Fullscreen;
    assert!(!gate(capture(1, vec![fullscreen])).target(&current, Mode::Screen));
}

#[test]
fn complete_native_set_cannot_drop_an_unreadable_inactive_user_space() {
    let only = physical(1, true, true, 101);
    let gate = |expected| NativeGate { shared: Rc::new(SharedDisplayInventory::default()), expected };
    let good = capture(1, vec![only.clone()]);
    let expected_current = Target { display_id: 21, space: uuid(101).to_ascii_uppercase() };
    let expected_inactive = Target { display_id: 21, space: uuid(102).to_ascii_uppercase() };
    let native = gate(good.clone());
    assert_eq!(native.exact_targets(Mode::PerSpace), Some(vec![expected_current.clone(), expected_inactive.clone()]));
    assert_eq!(native.exact_targets(Mode::Screen), Some(vec![expected_current]));
    assert!(native.physical_matches(21, &uuid(1)));
    assert!(native.physical_matches(21, &uuid(1).to_ascii_uppercase()));
    assert!(!native.physical_matches(22, &uuid(1)));
    assert!(!native.physical_matches(21, &uuid(2)));
    // A verified current row is insufficient if one inactive User row's
    // exact raw identity is missing, wildcard, malformed or canonical alias.
    for invalid in [None, Some(String::new()), Some("*".into()), Some("bogus".into()), Some(uuid(101))] {
        let mut malformed = good.clone();
        malformed.displays[0].topology.as_mut().unwrap().spaces[1].raw_uuid = invalid;
        let native = gate(malformed);
        assert!(native.exact_targets(Mode::PerSpace).is_none());
        assert!(native.exact_targets(Mode::Screen).is_none());
    }
    let mut wrong_physical = good.clone();
    wrong_physical.displays[0].physical_uuid = uuid(2);
    assert!(gate(wrong_physical).exact_targets(Mode::PerSpace).is_none());
    let mut wrong_number = good.clone();
    wrong_number.displays[0].display_number = 22;
    assert!(gate(wrong_number).exact_targets(Mode::PerSpace).is_none());
    let mut unknown = good.clone();
    unknown.epoch = None;
    assert!(gate(unknown).exact_targets(Mode::PerSpace).is_none());
    let mut no_current_user = only.clone();
    let topology = no_current_user.topology.as_mut().unwrap();
    topology.current.kind = Some(plan::SpaceKind::Fullscreen);
    topology.spaces[0].kind = plan::SpaceKind::Fullscreen;
    let fullscreen = gate(capture(1, vec![no_current_user]));
    assert!(fullscreen.exact_targets(Mode::Screen).is_none());
    assert_eq!(fullscreen.exact_targets(Mode::PerSpace), Some(vec![expected_inactive]));
    // A raw-empty singleton is runtime-default-only, never native persistent.
    let mut empty = only;
    let topology = empty.topology.as_mut().unwrap();
    topology.current.raw_uuid = Some(String::new());
    topology.spaces[0].raw_uuid = Some(String::new());
    topology.spaces.truncate(1);
    let empty = gate(capture(1, vec![empty]));
    assert!(empty.exact_targets(Mode::PerSpace).is_none());
    assert!(empty.exact_targets(Mode::Screen).is_none());
}

#[test]
fn native_gate_refuses_nonexact_inventory_even_if_current_row_looks_usable() {
    type Mutation = (&'static str, fn(&mut Capture));
    let good = capture(1, vec![physical(1, true, true, 101)]);
    let gate = |expected| NativeGate { shared: Rc::new(SharedDisplayInventory::default()), expected };
    let current = Target { display_id: 21, space: uuid(101).to_ascii_uppercase() };
    let baseline = gate(good.clone());
    assert!(baseline.valid_single_inventory().is_some());
    assert!(baseline.target(&current, Mode::Screen));
    // Each malformed inventory is evaluated independently, preserving a
    // valid-looking current target wherever possible.
    let mutations: [Mutation; 9] = [
        ("duplicate current/inactive numeric ID", |input| {
            input.displays[0].topology.as_mut().unwrap().spaces[1].space_number = 101;
        }),
        ("canonical but not literal current UUID", |input| {
            input.displays[0].topology.as_mut().unwrap().current.raw_uuid = Some(uuid(101));
        }),
        ("witness scale mismatch", |input| {
            input.single_physical_display.as_mut().unwrap().geometry.scale = 1.0;
        }),
        ("witness origin mismatch", |input| {
            input.single_physical_display.as_mut().unwrap().geometry.y += 1.0;
        }),
        ("missing primary", |input| {
            input.displays[0].primary = false;
        }),
        ("mirror", |input| {
            input.displays[0].mirrored = true;
        }),
        ("different physical UUID", |input| {
            input.displays[0].physical_uuid = uuid(2);
        }),
        ("current numeric ID absent", |input| {
            input.displays[0].topology.as_mut().unwrap().current.space_number = 999;
        }),
        ("current/list kind disagreement", |input| {
            input.displays[0].topology.as_mut().unwrap().current.kind = Some(plan::SpaceKind::System);
        }),
    ];
    for (name, mutate) in mutations {
        let mut malformed = good.clone();
        mutate(&mut malformed);
        let native = gate(malformed);
        assert!(native.valid_single_inventory().is_none(), "{name}");
        for mode in [Mode::Screen, Mode::PerSpace] {
            assert!(native.exact_targets(mode).is_none(), "{name}");
            assert!(!native.target(&current, mode), "{name}");
        }
    }
}

#[test]
fn inactive_typed_native_destination_blocks_entire_ordinary_gate() {
    use crate::engine::scoped_live::NativePolicy;
    use crate::model::scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey};
    use crate::model::{Assignment, Library};

    let observed = capture(1, vec![physical(1, true, true, 101)]);
    let native = NativeGate { shared: Rc::new(SharedDisplayInventory::default()), expected: observed.clone() };
    let scopes = native.destination_scopes().expect("complete exact observed User set");
    assert_eq!(scopes.len(), 2);
    let active =
        scopes.iter().find(|scope| scope.raw_space() == Some(uuid(101).to_ascii_uppercase().as_str())).unwrap();
    let inactive =
        scopes.iter().find(|scope| scope.raw_space() == Some(uuid(102).to_ascii_uppercase().as_str())).unwrap();
    let target = |physical, space| ScopedTarget::Space {
        display: DisplayKey::parse(&uuid(physical)).unwrap(),
        space: VerifiedSpaceKey::parse(&uuid(space)).unwrap(),
    };
    let mut library = Library::default();
    let assignment = Assignment { item: Some(uuid::Uuid::new_v4()), ..Default::default() };
    let detached = target(2, 102);
    library.placement.display_targets.set_assignment(&detached, assignment.clone()).unwrap();
    assert!(native.permits_ordinary_bindings(&library, NativePolicy::Ordinary));
    assert!(!native.permits_ordinary_bindings(&library, NativePolicy::TypedMutation));
    let current_physical_inactive = target(1, 102);
    library.placement.display_targets.set_assignment(&current_physical_inactive, assignment).unwrap();
    assert!(!active.uses_typed_binding(&library));
    assert!(inactive.uses_typed_binding(&library));
    assert!(NativePolicy::Ordinary.permits_ordinary(&library, [active.clone()]));
    assert!(!native.permits_ordinary_bindings(&library, NativePolicy::Ordinary));
    // A bound empty typed list is still explicit intent, not inheritance.
    let list = Assignment { playlist: Some(uuid::Uuid::new_v4()), ..Default::default() };
    library.placement.display_targets.set_assignment(&current_physical_inactive, list).unwrap();
    assert!(!native.permits_ordinary_bindings(&library, NativePolicy::Ordinary));
    library.placement.display_targets.set_assignment(&current_physical_inactive, Assignment::default()).unwrap();
    assert!(native.permits_ordinary_bindings(&library, NativePolicy::Ordinary));
    let mut incomplete = observed;
    incomplete.displays[0].topology.as_mut().unwrap().spaces[1].raw_uuid = None;
    let native = NativeGate { shared: Rc::new(SharedDisplayInventory::default()), expected: incomplete };
    assert!(!native.permits_ordinary_bindings(&library, NativePolicy::Ordinary));
}
