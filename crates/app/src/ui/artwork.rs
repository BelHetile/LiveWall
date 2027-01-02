//! Bounded artwork demand, separate from the complete accessible library rows.
use std::collections::{HashMap, HashSet, VecDeque, hash_map::Entry};

use crate::model::{Availability, ItemId};

pub(super) const MAX_ARTWORK: usize = 128;
pub(super) const BATCH: usize = 8;

// Priority producers put selected/desktop/visible rows before prefetch.
// A large or malformed viewport can never turn into an unbounded art load.
pub(super) fn prioritize(ids: impl IntoIterator<Item = ItemId>, visible: impl Fn(ItemId) -> bool) -> Vec<ItemId> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| visible(*id) && seen.insert(*id)).take(MAX_ARTWORK).collect()
}

/// Index of the current redacted UI projection only. Rebuilt on actual
/// projection replacement, never on a viewport, filter or sort change.
/// None marks an ambiguous duplicate UUID; it never becomes a lookup.
#[derive(Default)]
pub(super) struct Projection {
    positions: HashMap<ItemId, Option<usize>>,
    retained: HashSet<ItemId>,
}

#[derive(Clone, Copy)]
pub(super) struct RowState {
    pub id: ItemId,
    pub reference: bool,
    pub availability: Availability,
}

impl RowState {
    fn available(self) -> bool {
        self.availability != Availability::Unavailable
            && (!self.reference || self.availability == Availability::Available)
    }
}

impl Projection {
    /// Hidden windows have no artwork. Reopening rebuilds the index from the current redacted rows.
    pub fn for_window(visible: bool, rows: impl IntoIterator<Item = (ItemId, bool)>) -> (Self, Vec<usize>) {
        if visible { Self::from_rows(rows) } else { (Self::default(), Vec::new()) }
    }

    /// A single pass over newly projected visible rows. Track only actual
    /// retained images, never all requested IDs. Return any duplicate or
    /// unexpectedly over-cap image rows so the caller releases them before
    /// installing the projection. No hidden model rows enter this index.
    pub fn from_rows(rows: impl IntoIterator<Item = (ItemId, bool)>) -> (Self, Vec<usize>) {
        let mut projection = Self::default();
        let mut rejected = Vec::new();
        for (position, (id, has_image)) in rows.into_iter().enumerate() {
            match projection.positions.entry(id) {
                Entry::Vacant(slot) => {
                    slot.insert(Some(position));
                    if has_image {
                        if projection.retained.len() < MAX_ARTWORK {
                            projection.retained.insert(id);
                        } else {
                            rejected.push(position);
                        }
                    }
                }
                Entry::Occupied(mut slot) => {
                    if let Some(previous) = slot.insert(None)
                        && projection.retained.remove(&id)
                    {
                        rejected.push(previous);
                    }
                    if has_image {
                        rejected.push(position);
                    }
                }
            }
        }
        (projection, rejected)
    }

    /// A stale ordinal must not authorize work on another row, even if a
    /// same-length projection was replaced without rebuilding the index.
    pub fn position(&self, id: ItemId, row_id: impl FnOnce(usize) -> Option<ItemId>) -> Option<usize> {
        let position = self.positions.get(&id).copied().flatten()?;
        (row_id(position) == Some(id)).then_some(position)
    }

    /// The caller provides only existing priority candidates and the current
    /// visible row state. Availability is never memoized with the ordinal.
    pub fn prioritize_available(
        &self,
        ids: impl IntoIterator<Item = ItemId>,
        row: impl Fn(usize) -> Option<RowState>,
    ) -> Vec<ItemId> {
        prioritize(ids, |id| {
            self.positions
                .get(&id)
                .copied()
                .flatten()
                .and_then(&row)
                .is_some_and(|state| state.id == id && state.available())
        })
    }

    pub fn retained_ids(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.retained.iter().copied()
    }

    /// Record the actual projected image after hydration. Refuse ambiguous
    /// or over-cap additions instead of silently losing eviction accounting.
    pub fn record_image(&mut self, id: ItemId, present: bool) -> bool {
        if !present {
            self.retained.remove(&id);
            return true;
        }
        if self.positions.get(&id).copied().flatten().is_none()
            || (self.retained.len() >= MAX_ARTWORK && !self.retained.contains(&id))
        {
            return false;
        }
        self.retained.insert(id);
        true
    }

    /// Evict only the bounded set of images that actually exist. This also
    /// handles unchanged demand after a rebuild (or rejected cache entries).
    pub fn take_departed(&mut self, mut wants: impl FnMut(ItemId) -> bool) -> Vec<ItemId> {
        let mut departed = Vec::new();
        self.retained.retain(|id| {
            if wants(*id) {
                true
            } else {
                departed.push(*id);
                false
            }
        });
        departed
    }

    pub fn clear_retained(&mut self) {
        self.retained.clear();
    }
}
/// A short-lived lookup of only a hydration batch's requested IDs in the
/// actual App library. No visible projection ordinal, no cached authority.
/// Continue through all rows so even a late duplicate remains ambiguous.
#[derive(Clone, Copy)]
enum BatchEntry {
    Missing,
    Unique(usize),
    Ambiguous,
}

#[derive(Default)]
pub(super) struct BatchPositions {
    entries: HashMap<ItemId, BatchEntry>,
}

impl BatchPositions {
    pub fn from_rows(ids: &[ItemId], rows: impl IntoIterator<Item = ItemId>) -> Self {
        if ids.is_empty() || ids.len() > BATCH {
            return Self::default();
        }
        let mut entries: HashMap<_, _> = ids.iter().copied().map(|id| (id, BatchEntry::Missing)).collect();
        for (index, id) in rows.into_iter().enumerate() {
            if let Some(entry) = entries.get_mut(&id) {
                *entry = match *entry {
                    BatchEntry::Missing => BatchEntry::Unique(index),
                    BatchEntry::Unique(_) | BatchEntry::Ambiguous => BatchEntry::Ambiguous,
                };
            }
        }
        Self { entries }
    }

    pub fn position(&self, id: ItemId) -> Option<usize> {
        match self.entries.get(&id)? {
            BatchEntry::Unique(index) => Some(*index),
            BatchEntry::Missing | BatchEntry::Ambiguous => None,
        }
    }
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
        self.refill();
    }

    // An obsolete/inapplicable worker result only releases capacity. Never
    // manufacture demand, restore a satisfied row, or clear a newer failure.
    pub fn released(&mut self, id: ItemId, recheck: bool) {
        self.deferred.remove(&id);
        if recheck && self.wants(id) && !self.failed.contains(&id) && !self.todo.contains(&id) {
            self.todo.push_front(id);
        }
        self.refill();
    }

    pub fn refill(&mut self) {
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
    fn live_batch_positions_visit_library_once_and_retain_only_requested_ids() {
        use std::cell::Cell;
        for count in [128usize, 512, 1000] {
            let mut rows: Vec<_> = (1..=count).map(|id| ItemId::from_u128(u128::try_from(id).unwrap())).collect();
            let wanted = rows[count - BATCH..].to_vec();
            for _ in 0..2 {
                let visited = Cell::new(0);
                let found = BatchPositions::from_rows(
                    &wanted,
                    rows.iter().copied().inspect(|_| visited.set(visited.get() + 1)),
                );
                assert_eq!(visited.get(), count);
                assert_eq!(found.entries.len(), BATCH);
                for id in &wanted {
                    assert_eq!(found.position(*id), rows.iter().position(|row| row == id));
                }
                assert_eq!(found.position(ItemId::from_u128(1)), None);
                rows.reverse();
            }
        }
    }

    #[test]
    fn live_batch_positions_refuse_missing_late_duplicates_and_malformed_demand() {
        let [first, repeated, missing, unrelated] = [1, 2, 3, 4].map(ItemId::from_u128);
        let rows = [repeated, first, unrelated, repeated, repeated];
        let found = BatchPositions::from_rows(&[first, repeated, repeated, missing], rows);
        assert_eq!(found.entries.len(), 3);
        assert_eq!(found.position(first), Some(1));
        assert_eq!(found.position(repeated), None);
        assert_eq!(found.position(missing), None);
        assert_eq!(found.position(unrelated), None);
        let over = BatchPositions::from_rows(&[first; BATCH + 1], rows);
        assert!(over.entries.is_empty());
        assert_eq!(over.position(first), None);
    }

    #[test]
    fn obsolete_completion_wakes_pending_current_source_once_without_erasing_new_failure() {
        let [id, other] = [1, 2].map(ItemId::from_u128);
        let mut demand = Demand::default();
        demand.set(vec![id, other]);
        assert_eq!(demand.take_batch(), vec![id, other]);
        demand.source_changed(id);
        demand.revisit();
        assert_eq!(demand.take_batch(), vec![id, other]); // current read sees old permit
        demand.defer(other);
        demand.released(id, true);
        demand.released(id, true);
        assert_eq!(demand.take_batch(), vec![id, other]);
        demand.completed(id, false); // a real failure at the current revision
        demand.released(id, true);
        assert!(!demand.ready());
        demand.source_changed(id);
        demand.revisit();
        assert_eq!(demand.take_batch(), vec![id, other]);
        demand.defer(other);
        demand.released(id, false); // satisfied/ineligible; other work still resumes
        assert_eq!(demand.take_batch(), vec![other]);
        demand.clear();
        demand.released(id, true);
        assert!(!demand.ready());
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

#[cfg(test)]
#[path = "artwork_index_stress.rs"]
mod artwork_index_stress;
