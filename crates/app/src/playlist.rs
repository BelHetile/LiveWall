//! Selection for one active playlist assignment. No timers, `AppKit` or disk I/O.

use std::collections::HashSet;

use crate::model::{Availability, Item, ItemId};

/// A playlist can be assigned while a member's external source is still being
/// checked. This is admission to checking, not authorization to play a source.
/// The common playable path needs no checking scan at all.
pub fn assignable_or_checking<'a>(
    eligible: &[ItemId],
    raw: &[ItemId],
    items: impl IntoIterator<Item = &'a Item>,
) -> bool {
    if !eligible.is_empty() {
        return true;
    }
    if raw.is_empty() {
        return false;
    }
    let members: HashSet<_> = raw.iter().copied().collect();
    items
        .into_iter()
        .any(|item| item.is_external() && item.availability == Availability::Unknown && members.contains(&item.id))
}

/// The schedule editor keeps the last valid timer interval when switching to
/// a mode where that field is disabled. A discarded draft never changes the
/// saved playlist. Only saving in Timer mode requires valid input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntervalDraft(u32);

impl IntervalDraft {
    pub fn new(minutes: u32) -> Self {
        Self(if (1..=1440).contains(&minutes) { minutes } else { 30 })
    }

    fn parse(input: &str) -> Option<u32> {
        input.trim().parse::<u32>().ok().filter(|value| (1..=1440).contains(value))
    }

    pub fn leave_timer(&mut self, input: &str) {
        if let Some(minutes) = Self::parse(input) {
            self.0 = minutes;
        }
    }

    pub fn value(self, timer: bool, input: &str) -> Option<u32> {
        if timer { Self::parse(input) } else { Some(self.0) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Next,
    Previous,
}

pub fn ordered(items: &[ItemId], current: Option<ItemId>, direction: Direction) -> Option<ItemId> {
    if items.is_empty() {
        return None;
    }
    let at = current.and_then(|id| items.iter().position(|item| *item == id));
    let index = match direction {
        Direction::Next => at.map_or(0, |index| (index + 1) % items.len()),
        Direction::Previous => at.map_or(items.len() - 1, |index| (index + items.len() - 1) % items.len()),
    };
    Some(items[index])
}

/// Explicit Random is independent of the playlist's auto-rotation setting.
pub fn random(items: &[ItemId], current: Option<ItemId>, index: impl FnOnce(usize) -> usize) -> Option<ItemId> {
    if items.is_empty() {
        return None;
    }
    let at = current.and_then(|id| items.iter().position(|item| *item == id));
    if let Some(at) = at.filter(|_| items.len() > 1) {
        let len = items.len() - 1;
        let choice = index(len) % len;
        return Some(items[choice + usize::from(choice >= at)]);
    }
    Some(items[index(items.len()) % items.len()])
}

/// A bounded no-repeat shuffle cycle for one target. The current item counts
/// as seen, every other eligible member is chosen once before a reset, and
/// a lock/removal/unplayable change cannot return a stale id.
#[derive(Debug, Default)]
pub struct ShuffleCycle {
    seen: HashSet<ItemId>,
}

impl ShuffleCycle {
    pub fn choose(
        &mut self,
        items: &[ItemId],
        current: Option<ItemId>,
        index: impl FnOnce(usize) -> usize,
    ) -> Option<ItemId> {
        if items.len() <= 1 {
            self.seen.clear();
            let item = items.first().copied()?;
            self.seen.insert(item);
            return Some(item);
        }
        let eligible: HashSet<ItemId> = items.iter().copied().collect();
        self.seen.retain(|id| eligible.contains(id));
        let current = current.filter(|id| eligible.contains(id));
        if let Some(current) = current {
            self.seen.insert(current);
        }
        if self.seen.len() == eligible.len() {
            self.seen.clear();
            if let Some(current) = current {
                self.seen.insert(current);
            }
        }
        let available: Vec<ItemId> = items.iter().copied().filter(|id| !self.seen.contains(id)).collect();
        if available.is_empty() {
            // Callers supply deduplicated eligible lists; fail safe even for an
            // accidental duplicated singleton rather than modulo zero.
            return items.first().copied();
        }
        let selected = available[index(available.len()) % available.len()];
        self.seen.insert(selected);
        Some(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn ids(count: u128) -> Vec<ItemId> {
        (1..=count).map(Uuid::from_u128).collect()
    }

    #[test]
    fn assignment_check_skips_playable_rows_and_visits_empty_path_at_most_once() {
        let template: Item = serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(), "kind": "image", "title": "fixture",
            "path": "fixture.png", "added_at": "2024-01-01T00:00:00Z"
        }))
        .unwrap();
        for count in [1_000, 10_000] {
            let raw = ids(count);
            let mut items: Vec<_> = raw.iter().map(|id| Item { id: *id, ..template.clone() }).collect();
            let mut visits = 0;
            assert!(assignable_or_checking(&raw, &raw, items.iter().inspect(|_| visits += 1)));
            assert_eq!(visits, 0);

            for item in &mut items {
                item.availability = Availability::Unavailable;
            }
            assert!(!assignable_or_checking(&[], &raw, items.iter().inspect(|_| visits += 1)));
            assert_eq!(visits, items.len());
        }
    }

    #[test]
    fn pending_reference_admission_requires_a_matching_unknown_external_member() {
        use crate::model::{FileTime, MediaStorage, SourceFingerprint, SourceIdentity};

        let mut item: Item = serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(1), "kind": "image", "title": "fixture",
            "path": "fixture.png", "added_at": "2024-01-01T00:00:00Z"
        }))
        .unwrap();
        let raw = [item.id, item.id];
        assert!(!assignable_or_checking(&[], &raw, [&item]));
        item.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { volume: None, device: 1, inode: 1, birth: None },
                size: 1,
                modified: FileTime { seconds: 1, nanoseconds: 0 },
            },
        };
        assert!(!item.is_playable());
        assert!(!assignable_or_checking(&[], &[], [&item]));
        assert!(!assignable_or_checking(&[], &[Uuid::from_u128(2)], [&item]));
        assert!(assignable_or_checking(&[], &raw, [&item]));
        for state in [Availability::Unavailable, Availability::Available] {
            item.availability = state;
            assert!(!assignable_or_checking(&[], &raw, [&item]));
        }
    }

    #[test]
    fn interval_draft_ignores_disabled_invalid_field_and_preserves_valid_changes() {
        let saved = IntervalDraft::new(44);
        let mut draft = saved;
        for invalid in ["", "abc", "0", "1441", "-1"] {
            assert_eq!(draft.value(true, invalid), None);
            draft.leave_timer(invalid);
            assert_eq!(draft.value(false, invalid), Some(44));
        }
        // A valid edit survives leaving Timer; later invalid input does not
        // overwrite that valid value. Returning to Timer still validates.
        draft.leave_timer(" 77 ");
        assert_eq!(draft.value(false, ""), Some(77));
        draft.leave_timer("");
        assert_eq!(draft.value(false, ""), Some(77));
        assert_eq!(draft.value(true, ""), None);
        assert_eq!(draft.value(true, "1"), Some(1));
        assert_eq!(draft.value(true, "1440"), Some(1440));
        // Cancellation drops only the draft; the original interval stays put.
        assert_eq!(saved.value(false, ""), Some(44));
        assert_eq!(IntervalDraft::new(30).value(false, ""), Some(30));
        assert_eq!(IntervalDraft::new(0).value(false, ""), Some(30));
    }

    #[test]
    fn ordered_wrap_and_random_exclude_the_current_when_possible() {
        let all = ids(3);
        assert_eq!(ordered(&all, None, Direction::Next), Some(all[0]));
        assert_eq!(ordered(&all, None, Direction::Previous), Some(all[2]));
        assert_eq!(ordered(&all, Some(all[2]), Direction::Next), Some(all[0]));
        assert_eq!(ordered(&all, Some(all[0]), Direction::Previous), Some(all[2]));
        assert_eq!(ordered(&[], None, Direction::Next), None);
        for at in &all {
            for i in 0..all.len() - 1 {
                let item = random(&all, Some(*at), |_| i).unwrap();
                assert_ne!(item, *at);
            }
        }
        assert_eq!(random(&all[..1], Some(all[0]), |_| 0), Some(all[0]));
        assert_eq!(random(&[], None, |_| panic!("empty list")), None);
    }

    #[test]
    fn shuffles_every_member_before_repeating_and_prunes_stale_history() {
        let all = ids(12);
        let mut cycle = ShuffleCycle::default();
        let mut current = Some(all[0]);
        let mut seen = HashSet::from([all[0]]);
        for i in 0..11 {
            let next = cycle.choose(&all, current, |len| i % len).unwrap();
            assert_ne!(Some(next), current);
            assert!(seen.insert(next));
            current = Some(next);
        }
        assert_eq!(seen.len(), all.len());
        let next = cycle.choose(&all, current, |_| 0).unwrap();
        assert_ne!(Some(next), current);
        let reduced = &all[8..];
        let mut current = Some(next);
        for i in 0..200 {
            let next = cycle.choose(reduced, current, |len| i % len).unwrap();
            assert!(reduced.contains(&next));
            assert_ne!(Some(next), current);
            assert!(cycle.seen.iter().all(|id| reduced.contains(id)));
            current = Some(next);
        }
        assert_eq!(cycle.choose(&[], current, |_| panic!("empty")), None);
        assert!(cycle.seen.is_empty());
    }
}
