//! Pure static-admission quiet-placement test after local Lock decoupling.
//! Actual OS lease debt and owner verification remain separate requirements.
use super::quiet_placement;
use crate::model::{Assignment, Library, LockAssignment};
use uuid::Uuid;

#[test]
fn legacy_local_lock_history_cannot_permanently_block_quiet_static_plan() {
    let item = Uuid::from_u128(44);
    let choices = [None, Some(LockAssignment { item, time: 6.25 })];
    for saved in choices {
        for legacy in choices {
            let mut library = Library::default();
            library.placement.lock = saved;
            library.placement.shortcut_lock_back = legacy;
            assert!(quiet_placement(&library), "local-only metadata is not an OS assignment");
            library.placement.default.item = Some(item);
            assert!(!quiet_placement(&library));
            library.placement.default.item = None;
            library
                .placement
                .spaces
                .insert("A".into(), Assignment { playlist: Some(Uuid::from_u128(55)), ..Default::default() });
            assert!(!quiet_placement(&library), "bound empty desktop playlist remains an assignment");
            library.placement.spaces.clear();
            library.placement.shortcut_back = Some(item);
            assert!(!quiet_placement(&library), "existing conservative desktop shortcut guard remains");
        }
    }
}
