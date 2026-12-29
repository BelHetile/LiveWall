//! Pure runtime-work gate; no reference file or renderer access.
use super::reference_runtime_needed;
use crate::model::{Assignment, LockAssignment, Placement};
use std::cell::Cell;
use uuid::Uuid;

#[test]
fn local_only_preview_and_legacy_history_do_not_start_runtime_reconciliation() {
    let item = Uuid::from_u128(77);
    let list = Uuid::from_u128(88);
    let choices = [None, Some(LockAssignment { item, time: 8.0 })];
    for lock in choices {
        for history in choices {
            let mut placement = Placement { lock, shortcut_lock_back: history, ..Default::default() };
            // A bare geometry/default row does not imply an assignment.
            placement.spaces.insert("A".into(), Assignment::default());
            let calls = Cell::new(0);
            let inactive = || {
                calls.set(calls.get() + 1);
                false
            };
            assert!(!reference_runtime_needed(&placement, false, inactive));
            assert_eq!(calls.get(), 1, "only inspect whether an old renderer needs retirement");
            assert!(reference_runtime_needed(&placement, true, || panic!("rotation short-circuits renderer check")));
            assert!(reference_runtime_needed(&placement, false, || true), "retain actual orphan reconciliation");
            placement.default.playlist = Some(list);
            assert!(reference_runtime_needed(&placement, false, || panic!("empty bound playlist still active intent")));
            placement.default.playlist = None;
            placement.spaces.get_mut("A").unwrap().item = Some(item);
            assert!(reference_runtime_needed(&placement, false, || panic!("actual desktop assignment short-circuits")));
        }
    }
}
