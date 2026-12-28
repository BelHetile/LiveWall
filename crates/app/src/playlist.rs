//! Selection for one active playlist assignment. No timers, `AppKit` or disk I/O.

use std::collections::HashSet;

use crate::model::ItemId;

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
