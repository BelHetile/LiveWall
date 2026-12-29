//! Independent synthetic shadow-host tests. No native calls or user state.
use super::{
    Action, CurrentSpaceObservation, DisplayObservation, Geometry, ObservationEpoch, PlanError, Reconciler,
    Reconciliation, SpaceKind, SpaceObservation, SurfaceInstance, SurfaceKey, TopologyObservation,
};
use std::collections::{BTreeMap, BTreeSet};

fn epoch(value: u64) -> Option<ObservationEpoch> {
    ObservationEpoch::new(value)
}

fn uuid(n: u64) -> String {
    format!("10000000-0000-4000-8000-{n:012x}")
}

#[derive(Clone, Debug)]
struct ModelDisplay {
    uuid: String,
    number: u32,
    primary: bool,
    mirror: bool,
    geometry: Geometry,
    spaces: Vec<(String, u64)>,
    active: usize,
}

impl ModelDisplay {
    fn new(index: u64, number: u32, primary: bool) -> Self {
        Self {
            uuid: uuid(index),
            number,
            primary,
            mirror: false,
            geometry: Geometry {
                x: if index.is_multiple_of(2) { -1200.0 } else { 0.0 },
                y: if index.is_multiple_of(3) { -30.0 } else { 0.0 },
                width: 1200.0,
                height: 800.0,
                scale: if index.is_multiple_of(2) { 2.0 } else { 1.0 },
            },
            spaces: (1..=2).map(|local| (uuid(100 + index * 10 + local), index * 10 + local)).collect(),
            active: 0,
        }
    }

    fn observation(&self) -> DisplayObservation {
        let (raw, number) = &self.spaces[self.active];
        DisplayObservation {
            physical_uuid: self.uuid.clone(),
            display_number: self.number,
            primary: self.primary,
            mirrored: self.mirror,
            geometry: self.geometry,
            topology: Some(TopologyObservation {
                current: CurrentSpaceObservation {
                    raw_uuid: Some(raw.clone()),
                    space_number: *number,
                    kind: Some(SpaceKind::User),
                },
                spaces: self
                    .spaces
                    .iter()
                    .map(|(raw, number)| SpaceObservation {
                        raw_uuid: Some(raw.clone()),
                        space_number: *number,
                        kind: SpaceKind::User,
                    })
                    .collect(),
            }),
        }
    }
}

type LogicalKey = (String, String);
type LogicalValue = (u32, u64, Geometry, bool);

fn oracle(displays: &[ModelDisplay]) -> BTreeMap<LogicalKey, LogicalValue> {
    // All valid generated rows are constructed independently as distinct
    // canonical UUIDs and positive numeric IDs. Mirror is an explicit refusal.
    let mut desired = BTreeMap::new();
    for display in displays.iter().filter(|display| !display.mirror) {
        for (index, (space, number)) in display.spaces.iter().enumerate() {
            assert!(
                desired
                    .insert(
                        (display.uuid.clone(), space.clone()),
                        (display.number, *number, display.geometry, index == display.active),
                    )
                    .is_none()
            );
        }
    }
    desired
}

fn observed(host: &BTreeMap<SurfaceKey, SurfaceInstance>) -> BTreeMap<LogicalKey, LogicalValue> {
    host.values()
        .map(|instance| {
            let spec = &instance.spec;
            let (display, space) = spec.key.persistent_target().expect("verified generated targets only");
            (
                (display.as_str().to_owned(), space.as_str().to_owned()),
                (spec.display_number, spec.observed_space_number, spec.geometry, spec.active),
            )
        })
        .collect()
}

fn replay(
    host: &mut BTreeMap<SurfaceKey, SurfaceInstance>,
    result: &Reconciliation,
    retired: &mut Vec<SurfaceInstance>,
) {
    let mut reconfiguring = BTreeMap::new();
    let mut attaching = false;
    for action in &result.actions {
        match action {
            Action::Remove(old) => {
                assert!(!attaching, "retire all old bindings before attaching");
                assert_eq!(host.remove(&old.spec.key).as_ref(), Some(old));
                retired.push(old.clone());
            }
            Action::RetireForReconfigure(old) => {
                assert!(!attaching);
                assert_eq!(host.remove(&old.spec.key).as_ref(), Some(old));
                assert!(reconfiguring.insert(old.spec.key.clone(), old.clone()).is_none());
                retired.push(old.clone());
            }
            Action::Create(next) => {
                attaching = true;
                assert!(!retired.iter().any(|old| old.generation == next.generation));
                assert!(host.insert(next.spec.key.clone(), next.clone()).is_none());
            }
            Action::Reconfigure { previous, next } => {
                attaching = true;
                assert_eq!(reconfiguring.remove(&next.spec.key).as_ref(), Some(previous));
                assert_ne!(previous.generation, next.generation);
                assert!(!retired.iter().any(|old| old.generation == next.generation));
                assert!(host.insert(next.spec.key.clone(), next.clone()).is_none());
            }
        }
        let mut display_owners = BTreeMap::new();
        let mut space_owners = BTreeMap::new();
        for row in host.values() {
            let display = row.spec.key.display.as_str();
            assert!(display_owners.insert(row.spec.display_number, display).is_none_or(|old| old == display));
            assert!(space_owners.insert(row.spec.observed_space_number, display).is_none_or(|old| old == display));
        }
    }
    assert!(reconfiguring.is_empty(), "every retired reconfigure has a matching fresh attachment");
}

fn check_callbacks(reconciler: &Reconciler, retired: &[SurfaceInstance]) {
    for old in retired {
        assert!(!reconciler.accepts_render_callback(&old.spec.key, old.generation));
    }
    for (key, live) in reconciler.instances() {
        assert_eq!(reconciler.accepts_render_callback(key, live.generation), live.spec.active);
    }
}

#[test]
fn native_space_number_swap_retires_both_physical_bindings_before_any_install() {
    let mut a = ModelDisplay::new(1, 101, true);
    let mut b = ModelDisplay::new(2, 102, false);
    let mut r = Reconciler::default();
    let mut host = BTreeMap::new();
    let mut retired = Vec::new();
    let first = r.reconcile(epoch(1), &[a.observation(), b.observation()]);
    replay(&mut host, &first, &mut retired);
    let old = host.clone();
    std::mem::swap(&mut a.spaces[0].1, &mut b.spaces[0].1);
    let next = r.reconcile(epoch(1), &[a.observation(), b.observation()]);
    assert!(next.failure.is_none());
    assert_eq!(next.actions.len(), 4);
    assert!(next.actions[..2].iter().all(|action| matches!(action, Action::RetireForReconfigure(_))));
    assert!(next.actions[2..].iter().all(|action| matches!(action, Action::Reconfigure { .. })));
    replay(&mut host, &next, &mut retired);
    assert_eq!(observed(&host), oracle(&[a.clone(), b.clone()]));
    assert_eq!(&host, r.instances());
    assert_eq!(old.len(), host.len());
    check_callbacks(&r, &retired);

    // Mirror or refused peer does not make its conflicting native numeric
    // Space identity disappear. Both involved displays must be refused.
    b.mirror = true;
    b.spaces[1].1 = a.spaces[1].1;
    let refused = r.reconcile(epoch(1), &[a.observation(), b.observation()]);
    assert!(refused.failure.is_none());
    assert_eq!(refused.refusals.len(), 2);
    replay(&mut host, &refused, &mut retired);
    assert!(host.is_empty());
    check_callbacks(&r, &retired);
}

#[test]
fn fatal_snapshot_and_unknown_epoch_recovery_never_reuse_a_callback_generation() {
    let a = ModelDisplay::new(1, 101, true);
    let b = ModelDisplay::new(2, 102, false);
    let valid = [a.observation(), b.observation()];
    let mut r = Reconciler::default();
    let mut host = BTreeMap::new();
    let mut retired = Vec::new();
    replay(&mut host, &r.reconcile(epoch(11), &valid), &mut retired);
    let mut invalid = valid.clone();
    invalid[1].display_number = invalid[0].display_number;
    let failed = r.reconcile(epoch(11), &invalid);
    assert_eq!(failed.failure, Some(PlanError::DuplicateDisplayIdentity));
    replay(&mut host, &failed, &mut retired);
    assert!(host.is_empty());
    replay(&mut host, &r.reconcile(epoch(11), &valid), &mut retired);
    assert_eq!(observed(&host), oracle(&[a.clone(), b.clone()]));
    check_callbacks(&r, &retired);
    let unknown = r.reconcile(None, &valid);
    assert_eq!(unknown.failure, Some(PlanError::AuthorityUnverified));
    replay(&mut host, &unknown, &mut retired);
    assert!(host.is_empty());
    let stale = r.reconcile(epoch(11), &valid);
    assert_eq!(stale.failure, Some(PlanError::StaleAuthorityEpoch));
    replay(&mut host, &stale, &mut retired);
    assert!(host.is_empty());
    replay(&mut host, &r.reconcile(epoch(12), &valid), &mut retired);
    assert_eq!(observed(&host), oracle(&[a, b]));
    check_callbacks(&r, &retired);
}

fn next(bits: &mut u64) -> u64 {
    *bits ^= *bits << 13;
    *bits ^= *bits >> 7;
    *bits ^= *bits << 17;
    *bits
}

#[test]
fn independent_seeded_shadow_host_matches_valid_observations_and_rejects_stale_frames() {
    for seed in [0xD15A_1A7E_u64, 0xC0FF_EE77, 0x9E37_79B9, 0xBAD5_AACE] {
        let mut bits = seed;
        let mut r = Reconciler::default();
        let mut host = BTreeMap::new();
        let mut retired = Vec::new();
        let mut epoch_value = 1u64;
        let mut displays = vec![ModelDisplay::new(1, 101, true), ModelDisplay::new(2, 102, false)];
        for step in 0..256_u64 {
            let choice = next(&mut bits);
            let selected = usize::try_from(choice % u64::try_from(displays.len()).unwrap()).unwrap();
            match choice % 8 {
                0 if displays.len() < 3 => {
                    let current: BTreeSet<_> = displays.iter().map(|d| d.uuid.as_str()).collect();
                    let index = (1..=3).find(|index| !current.contains(uuid(*index).as_str())).unwrap();
                    displays.push(ModelDisplay::new(index, 100 + u32::try_from(index).unwrap(), false));
                }
                1 if displays.len() > 1 => {
                    displays.remove(selected);
                }
                2 => {
                    displays[selected].active = 1 - displays[selected].active;
                }
                3 => {
                    let d = &mut displays[selected];
                    d.geometry.width = 1000.0 + f64::from(u16::try_from(choice % 301).unwrap());
                    d.geometry.scale = if d.geometry.scale < 1.5 { 2.0 } else { 1.0 };
                }
                4 => {
                    displays.reverse();
                }
                5 => {
                    displays[selected].mirror = !displays[selected].mirror;
                }
                6 if displays.len() > 1 => {
                    let (first, rest) = displays.split_at_mut(1);
                    std::mem::swap(&mut first[0].number, &mut rest[0].number);
                }
                _ => {
                    epoch_value += 1;
                }
            }
            // Normalize primary designation only, not geometry/physical identity.
            let primary = usize::try_from(next(&mut bits) % u64::try_from(displays.len()).unwrap()).unwrap();
            for (index, display) in displays.iter_mut().enumerate() {
                display.primary = index == primary;
            }
            // Reconnection may reuse an ID held by another model display after
            // prior swaps; make the intentionally valid generated model unique.
            let mut used = BTreeSet::new();
            for display in &mut displays {
                if !used.insert(display.number) {
                    let spare = (101..=105).find(|number| !used.contains(number)).unwrap();
                    display.number = spare;
                    used.insert(spare);
                }
            }
            let valid: Vec<_> = displays.iter().map(ModelDisplay::observation).collect();
            let result = r.reconcile(epoch(epoch_value), &valid);
            assert!(result.failure.is_none(), "seed {seed:x} step {step}");
            replay(&mut host, &result, &mut retired);
            assert_eq!(observed(&host), oracle(&displays), "seed {seed:x} step {step}");
            assert_eq!(&host, r.instances());
            check_callbacks(&r, &retired);
            // Identical snapshot in reverse order must generate no new work.
            let mut reversed = valid.clone();
            reversed.reverse();
            let unchanged = r.reconcile(epoch(epoch_value), &reversed);
            assert!(unchanged.actions.is_empty());
            replay(&mut host, &unchanged, &mut retired);
            if step.is_multiple_of(11) {
                let mut malformed = valid.clone();
                malformed[0].display_number = 0;
                let failure = r.reconcile(epoch(epoch_value), &malformed);
                assert_eq!(failure.failure, Some(PlanError::UnknownDisplayIdentity));
                replay(&mut host, &failure, &mut retired);
                assert!(host.is_empty());
                check_callbacks(&r, &retired);
                let recovered = r.reconcile(epoch(epoch_value), &valid);
                replay(&mut host, &recovered, &mut retired);
                assert_eq!(observed(&host), oracle(&displays));
                check_callbacks(&r, &retired);
            }
        }
    }
}

#[test]
fn current_system_space_keeps_user_surfaces_inactive_and_does_not_reuse_active_generation() {
    let a = ModelDisplay::new(1, 101, true);
    let mut observation = a.observation();
    let mut r = Reconciler::default();
    let mut host = BTreeMap::new();
    let mut retired = Vec::new();
    replay(&mut host, &r.reconcile(epoch(1), &[observation.clone()]), &mut retired);
    let topology = observation.topology.as_mut().unwrap();
    topology.spaces.push(SpaceObservation { raw_uuid: Some(uuid(999)), space_number: 999, kind: SpaceKind::System });
    topology.current =
        CurrentSpaceObservation { raw_uuid: Some(uuid(999)), space_number: 999, kind: Some(SpaceKind::System) };
    let system = r.reconcile(epoch(1), &[observation]);
    assert!(system.failure.is_none());
    assert!(system.refusals.is_empty());
    replay(&mut host, &system, &mut retired);
    assert_eq!(host.len(), a.spaces.len());
    assert!(host.values().all(|row| !row.spec.active));
    check_callbacks(&r, &retired);
    replay(&mut host, &r.reconcile(epoch(1), &[a.observation()]), &mut retired);
    assert_eq!(observed(&host), oracle(&[a]));
    check_callbacks(&r, &retired);
}
