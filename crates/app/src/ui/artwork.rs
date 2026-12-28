//! Bounded artwork demand, separate from the complete accessible library rows.
use std::collections::{HashSet, VecDeque};

use crate::model::ItemId;

pub(super) const MAX_ARTWORK: usize = 128;
pub(super) const BATCH: usize = 8;

// Priority producers put selected/desktop/visible rows before prefetch.
// A large or malformed viewport can never turn into an unbounded art load.
pub(super) fn prioritize(ids: impl IntoIterator<Item = ItemId>, visible: impl Fn(ItemId) -> bool) -> Vec<ItemId> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| visible(*id) && seen.insert(*id)).take(MAX_ARTWORK).collect()
}

#[derive(Default)]
pub(super) struct Demand {
    ids: Vec<ItemId>,
    wanted: HashSet<ItemId>,
    todo: VecDeque<ItemId>,
    deferred: HashSet<ItemId>,
    failed: HashSet<ItemId>,
}

impl Demand {
    pub fn ids(&self) -> &[ItemId] {
        &self.ids
    }

    pub fn wants(&self, id: ItemId) -> bool {
        self.wanted.contains(&id)
    }

    pub fn set(&mut self, ids: Vec<ItemId>) -> bool {
        let ids = prioritize(ids, |_| true);
        if self.ids == ids {
            return false;
        }
        let queued: HashSet<_> = self.todo.drain(..).collect();
        let previous = std::mem::replace(&mut self.wanted, ids.iter().copied().collect());
        self.ids = ids;
        self.failed.retain(|id| self.wanted.contains(id));
        self.deferred.retain(|id| self.wanted.contains(id));
        self.todo = self
            .ids
            .iter()
            .copied()
            .filter(|id| !self.failed.contains(id) && (!previous.contains(id) || queued.contains(id)))
            .collect();
        true
    }

    // A changed model revision may invalidate a previously failed image. An
    // unrelated redraw must not spin on an unrenderable thumbnail.
    pub fn source_changed(&mut self, id: ItemId) {
        self.failed.remove(&id);
    }

    pub fn revisit(&mut self) {
        self.todo = self.ids.iter().copied().filter(|id| !self.failed.contains(id)).collect();
        self.deferred.clear();
    }

    pub fn satisfied(&mut self, id: ItemId) {
        self.todo.retain(|other| *other != id);
        self.deferred.remove(&id);
        self.failed.remove(&id);
    }

    pub fn ready(&self) -> bool {
        !self.todo.is_empty()
    }

    pub fn take_batch(&mut self) -> Vec<ItemId> {
        self.todo.drain(..self.todo.len().min(BATCH)).collect()
    }

    pub fn defer(&mut self, id: ItemId) {
        if self.wants(id) {
            self.deferred.insert(id);
        }
    }

    pub fn failed(&mut self, id: ItemId) {
        if self.wants(id) {
            self.failed.insert(id);
            self.todo.retain(|other| *other != id);
            self.deferred.remove(&id);
        }
    }

    // Every actual worker completion creates room, including a failed or
    // cancelled request. Never requeue the departed UUID itself.
    pub fn completed(&mut self, id: ItemId, retry: bool) {
        if self.wants(id) {
            if retry {
                self.failed.remove(&id);
                self.todo.retain(|other| *other != id);
                self.todo.push_front(id);
            } else {
                self.failed(id);
            }
        }
        for id in &self.ids {
            if self.deferred.remove(id) && !self.todo.contains(id) && !self.failed.contains(id) {
                self.todo.push_back(*id);
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Default, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) struct Metrics {
    pub visible: bool,
    pub tiles: usize,
    pub viewport: usize,
    pub demanded: usize,
    pub retained: usize,
    pub estimated_bytes: usize,
    pub peak_retained: usize,
    pub peak_estimated_bytes: usize,
    pub evicted: usize,
    pub pending: usize,
    pub peak_pending: usize,
    pub completed: usize,
    pub cancelled: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demand_prioritizes_visible_selected_and_caps_all_library_sizes() {
        for count in [128usize, 512, 1000] {
            let items: Vec<_> = (0..count).map(|id| ItemId::from_u128(u128::try_from(id + 1).unwrap())).collect();
            let selected = items[count - 1];
            let sealed = items[1];
            let wanted =
                prioritize([selected, items[0], selected].into_iter().chain(items.iter().copied()), |id| id != sealed);
            assert_eq!(wanted[0..2], [selected, items[0]]);
            assert!(!wanted.contains(&sealed));
            assert_eq!(wanted.len(), items.len().saturating_sub(1).min(MAX_ARTWORK));
            let mut queue = Demand::default();
            assert!(queue.set(wanted.clone()));
            let mut loaded = Vec::new();
            while queue.ready() {
                let batch = queue.take_batch();
                assert!(batch.len() <= BATCH);
                loaded.extend(batch);
            }
            assert_eq!(loaded, wanted);
            assert!(!queue.set(wanted));
        }
    }

    #[test]
    fn late_completion_does_not_restore_stale_demand_and_capacity_retries_only_deferred() {
        let [first, blocked, next] = [1, 2, 3].map(ItemId::from_u128);
        let mut demand = Demand::default();
        demand.set(vec![first, blocked]);
        assert_eq!(demand.take_batch(), vec![first, blocked]);
        demand.defer(blocked);
        demand.set(vec![blocked, next]);
        assert_eq!(demand.take_batch(), vec![next]);
        demand.completed(first, true);
        assert_eq!(demand.take_batch(), vec![blocked]);
        demand.completed(blocked, false);
        demand.revisit();
        assert_eq!(demand.take_batch(), vec![next]);
        demand.source_changed(blocked);
        demand.revisit();
        assert_eq!(demand.take_batch(), vec![blocked, next]);
        demand.clear();
        demand.completed(next, true);
        assert!(!demand.ready());
        assert!(demand.ids().is_empty());
    }
}

#[cfg(test)]
#[path = "artwork_stress.rs"]
mod artwork_stress;
