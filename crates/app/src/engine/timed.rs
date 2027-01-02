//! A queued `NSTimer` callback can outlive `invalidate()` or a reused surface/item key.
use std::collections::HashMap;
use std::hash::Hash;

use crate::model::ItemId;

pub(super) struct Scheduled<T> {
    pub token: ItemId,
    pub value: T,
}

// Consuming an old callback must not remove the replacement's live timer.
pub(super) fn take_current<K: Eq + Hash, T>(
    entries: &mut HashMap<K, Scheduled<T>>,
    key: &K,
    token: ItemId,
) -> Option<T> {
    if entries.get(key).is_none_or(|entry| entry.token != token) {
        return None;
    }
    return entries.remove(key).map(|entry| entry.value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::scoped_assignment::DisplayKey;
    use crate::platform::spaces::SurfaceKey;

    #[test]
    fn old_unload_tick_does_not_consume_replacement_timer() {
        let item = ItemId::from_u128(1);
        let old = ItemId::from_u128(2);
        let new = ItemId::from_u128(3);
        let mut pending = HashMap::from([(item, Scheduled { token: old, value: "old timer" })]);
        pending.remove(&item); // a resume invalidated the previous pause timer
        pending.insert(item, Scheduled { token: new, value: "replacement timer" });
        assert_eq!(take_current(&mut pending, &item, old), None);
        assert_eq!(pending.len(), 1);
        assert_eq!(take_current(&mut pending, &item, new), Some("replacement timer"));
        assert_eq!(take_current(&mut pending, &item, new), None);
    }

    #[test]
    fn stale_transition_completion_cannot_finish_next_or_other_surface() {
        let display = DisplayKey::parse("12345678-abcd-4abc-8abc-000000000001").unwrap();
        let first = SurfaceKey::new(display.clone(), "one");
        let second = SurfaceKey::new(display, "two");
        let old = ItemId::from_u128(1);
        let new = ItemId::from_u128(2);
        let other = ItemId::from_u128(3);
        let mut pending = HashMap::from([
            (first.clone(), Scheduled { token: new, value: "next transition" }),
            (second.clone(), Scheduled { token: other, value: "other surface" }),
        ]);
        assert_eq!(take_current(&mut pending, &first, old), None);
        assert_eq!(take_current(&mut pending, &first, other), None);
        assert_eq!(take_current(&mut pending, &first, new), Some("next transition"));
        assert_eq!(take_current(&mut pending, &second, other), Some("other surface"));
        assert!(pending.is_empty());
    }
}
