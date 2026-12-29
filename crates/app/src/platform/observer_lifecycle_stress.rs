//! Independent synthetic wire-to-observer-to-planner lifecycle regression.
//! No native call, real `WindowServer` identity, or app/desktop mutation.
use super::{Capture, NativeRefusal, Observer, Reading};
use crate::platform::multi_display_planner::{self as planner, Action, SurfaceKey};
use serde_json::{Value, json};

fn uuid(n: u64) -> String {
    format!("12345678-abcd-4abc-8abc-{n:012x}")
}

fn wire(primary: bool, two: bool, server_start: u64, spelling_upper: bool) -> Value {
    let display = |n: u64, number: u32, primary: bool, space: u64| {
        let raw = uuid(space);
        let raw = if spelling_upper { raw.to_ascii_uppercase() } else { raw };
        json!({
          "physical":{"physical_uuid":uuid(n),"display_number":number,"primary":primary,
            "online":true,"active":true,"awake":true,"mirrored":false,
            "geometry":{"x":if number==21 {0.0} else {-1920.0},"y":-40.0,"width":1920.0,"height":1080.0,
                        "scale":if number==21 {2.0} else {1.0}}},
          "topology":{"current":{"raw_uuid":raw,"space_number":space,"kind":"user"},
                      "spaces":[{"raw_uuid":raw,"space_number":space,"kind":"user"}]}
        })
    };
    let first = display(1, 21, primary, 100);
    let second = display(2, 22, !primary, 200);
    let (displays, single) = if two {
        (vec![first, second], Value::Null)
    } else {
        let single = first["physical"].clone();
        (vec![first], single)
    };
    json!({"status":"snapshot","authority":{"boot":uuid(500),
      "gui":{"login":11,"user":501,"console":{"present":false}},
      "windowserver":{"pid":42,"start_seconds":server_start,"start_microseconds":1},"connection":5},
      "displays":displays,"single":single})
}

fn read(observer: &mut Observer, wire: Value) -> Capture {
    observer.accept(serde_json::from_value::<Reading>(wire).unwrap())
}

fn assert_retire_first(actions: &[Action]) {
    let mut installing = false;
    for action in actions {
        match action {
            Action::Create(_) | Action::Reconfigure { .. } => installing = true,
            Action::Remove(_) | Action::RetireForReconfigure(_) => assert!(!installing),
        }
    }
}

#[test]
fn exact_raw_space_identity_is_not_silently_normalized_into_a_legacy_alias() {
    let mut observer = Observer::default();
    let mut reconciler = planner::Reconciler::default();
    let a = read(&mut observer, wire(true, false, 100, false));
    assert!(a.epoch.is_some());
    let raw = &a.displays[0].topology.as_ref().unwrap().spaces[0].raw_uuid;
    assert_eq!(raw.as_deref(), Some(uuid(100).as_str()));
    let created = reconciler.reconcile(a.epoch, &a.displays);
    assert_eq!(created.actions.len(), 1);
    let (key, generation) =
        reconciler.instances().iter().next().map(|(key, value)| (key.clone(), value.generation)).unwrap();
    let b = read(&mut observer, wire(true, false, 100, true));
    assert_eq!(b.epoch, a.epoch, "same actual native authority");
    assert_ne!(b.revision, a.revision, "raw legacy identity changed");
    let raw = &b.displays[0].topology.as_ref().unwrap().spaces[0].raw_uuid;
    assert_eq!(raw.as_deref(), Some(uuid(100).to_ascii_uppercase().as_str()));
    let planned = reconciler.reconcile(b.epoch, &b.displays);
    assert!(planned.actions.is_empty(), "canonical physical renderer identity is unchanged");
    assert!(reconciler.accepts_render_callback(&key, generation));
    // Current and listed literal identities disagree: no verified legacy alias.
    let mut mismatch = wire(true, false, 100, true);
    mismatch["displays"][0]["topology"]["current"]["raw_uuid"] = json!(uuid(100));
    let rejected = read(&mut observer, mismatch);
    assert!(rejected.epoch.is_none() && rejected.revision.is_none());
    assert!(rejected.single_physical_display.is_none());
    assert!(reconciler.reconcile(rejected.epoch, &rejected.displays).failure.is_some());
    assert!(!reconciler.accepts_render_callback(&key, generation));
}

#[test]
fn rejected_and_reacquired_exact_same_inventory_never_reuses_old_native_generation() {
    let mut observer = Observer::default();
    let mut reconciler = planner::Reconciler::default();
    let mut history = Vec::new();
    for tick in 0..96_u64 {
        let current = read(&mut observer, wire(tick.is_multiple_of(2), true, 100 + tick / 16, false));
        let update = reconciler.reconcile(current.epoch, &current.displays);
        assert!(update.failure.is_none());
        assert_retire_first(&update.actions);
        assert_eq!(reconciler.instances().len(), 2);
        for (old_key, old_generation) in &history {
            assert!(!reconciler.accepts_render_callback(old_key, *old_generation));
        }
        let active: Vec<(SurfaceKey, planner::Generation)> =
            reconciler.instances().iter().map(|(key, instance)| (key.clone(), instance.generation)).collect();
        if tick.is_multiple_of(3) {
            let repeat = read(&mut observer, wire(tick.is_multiple_of(2), true, 100 + tick / 16, false));
            assert_eq!(repeat.epoch, current.epoch);
            assert_eq!(repeat.revision, current.revision);
            assert!(reconciler.reconcile(repeat.epoch, &repeat.displays).actions.is_empty());
        }
        let lost = if tick.is_multiple_of(3) {
            observer.invalidate()
        } else {
            let reading = json!({"status":"refused","reason":
                if tick % 3 == 1 {"snapshot-changed"} else {"locked-session"},"legacy":null});
            read(&mut observer, reading)
        };
        assert!(lost.epoch.is_none() && lost.revision.is_none());
        assert!(matches!(
            lost.refusal,
            Some(NativeRefusal::AuthorityUnverified | NativeRefusal::SnapshotChanged | NativeRefusal::LockedSession)
        ));
        let retired = reconciler.reconcile(lost.epoch, &lost.displays);
        assert!(retired.failure.is_some());
        assert_eq!(retired.actions.len(), 2);
        assert!(retired.actions.iter().all(|a| matches!(a, Action::Remove(_))));
        assert!(reconciler.instances().is_empty());
        history.extend(active);
        for (old_key, old_generation) in &history {
            assert!(!reconciler.accepts_render_callback(old_key, *old_generation));
        }
        // Replaying the previously good capture cannot bridge lost authority.
        assert!(reconciler.reconcile(current.epoch, &current.displays).failure.is_some());
        assert!(reconciler.instances().is_empty());
    }
}
