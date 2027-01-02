use crate::model::ItemId;

// Native focus and selection can synchronously publish a different filtered projection.
pub(super) fn after(
    id: ItemId,
    callback: impl FnOnce(),
    resolve: impl FnOnce(ItemId) -> Option<usize>,
) -> Option<usize> {
    callback();
    resolve(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn changing_the_projection_inside_an_event_cannot_retarget_the_action() {
        let original: Vec<_> = (1..=64).map(ItemId::from_u128).collect();
        let seed: u32 =
            std::env::var("LIVEWALL_QA_SEED").map_or(0x7d09_3d63, |s| s.parse().expect("decimal LIVEWALL_QA_SEED"));
        println!("tile target seed={seed}");
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        };
        let visible = RefCell::new(original.clone());
        let target = original[2];
        assert_eq!(
            after(
                target,
                || {
                    visible.borrow_mut().remove(0);
                },
                |id| { visible.borrow().iter().position(|row| *row == id) }
            ),
            Some(1)
        );
        for turn in 0..2048 {
            let before = visible.borrow().clone();
            let clicked =
                before.get(usize::try_from(next()).unwrap() % before.len().max(1)).copied().unwrap_or(original[0]);
            let hidden_kind = u128::from(next() % 6);
            let unlocked = next() & 4 == 0;
            let deleted = original[usize::try_from(next()).unwrap() % original.len()];
            let descending = next() & 2 != 0;
            let mut projected = original.clone();
            projected.retain(|row| {
                *row != deleted && row.as_u128() % 6 != hidden_kind && (unlocked || !row.as_u128().is_multiple_of(3))
            });
            if descending {
                projected.reverse();
            }
            let expected = projected.iter().position(|row| *row == clicked);
            let selected = after(
                clicked,
                || {
                    visible.replace(projected);
                },
                |id| visible.borrow().iter().position(|row| *row == id),
            );
            assert_eq!(selected, expected, "seed={seed} turn={turn}");
            assert!(selected.is_none_or(|index| visible.borrow()[index] == clicked));
        }
    }
}
