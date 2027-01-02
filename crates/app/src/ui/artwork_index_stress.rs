//! Actual pure artwork index/demand operation-count tests. No App/OS, file
//! access, native image, clock timing, or simulated native renderer.
use std::cell::Cell;
use std::collections::HashSet;

use super::{BATCH, Demand, MAX_ARTWORK, Projection, RowState};
use crate::model::{Availability, ItemId};

#[test]
fn a_hidden_window_does_not_index_five_thousand_rows_before_reopening() {
    let count = Cell::new(0);
    for visible in [false, false, true] {
        let rows = (0..5_000).map(|i| {
            count.set(count.get() + 1);
            (id(i), false)
        });
        let (projection, rejected) = Projection::for_window(visible, rows);
        assert!(rejected.is_empty());
        assert_eq!(count.get(), if visible { 5_000 } else { 0 });
        assert_eq!(projection.position(id(4_999), |i| Some(id(i))), visible.then_some(4_999));
    }
}

#[test]
fn scrolling_five_thousand_rows_only_requests_arrivals_or_an_invalidated_image() {
    let count = 5000;
    let width = 32;
    let mut demand = Demand::default();
    let mut starts = 0;
    for offset in 0..=count - width {
        let ids: Vec<_> = (offset..offset + width).map(id).collect();
        demand.set(ids.clone());
        let mut issued = Vec::new();
        while demand.ready() {
            let batch = demand.take_batch();
            assert!(batch.len() <= BATCH);
            issued.extend(batch);
        }
        if offset == 0 {
            assert_eq!(issued, ids);
        } else {
            assert_eq!(issued, vec![id(offset + width - 1)]);
        }
        starts += issued.len();
        assert!(!demand.set(ids.clone()) && !demand.ready());
        if offset == 2500 {
            let edited = ids[9];
            demand.source_changed(edited);
            demand.revisit();
            for unchanged in ids.iter().copied().filter(|id| *id != edited) {
                demand.satisfied(unchanged);
            }
            assert_eq!(demand.take_batch(), vec![edited]);
            assert!(!demand.ready());
        }
    }
    assert_eq!(starts, count);
}

fn id(value: usize) -> ItemId {
    ItemId::from_u128(u128::try_from(value + 1).unwrap())
}

fn row(value: usize) -> RowState {
    RowState {
        id: id(value),
        reference: value.is_multiple_of(3),
        availability: if value.is_multiple_of(17) {
            Availability::Unavailable
        } else if value.is_multiple_of(11) {
            Availability::Unknown
        } else {
            Availability::Available
        },
    }
}

#[test]
fn scroll_lookup_and_retained_prune_work_is_bounded_independently_of_library_size() {
    for count in [128usize, 1_000, 10_000] {
        let rows: Vec<_> = (0..count).map(row).collect();
        let builds = Cell::new(0usize);
        let (mut projection, rejected) = Projection::from_rows(rows.iter().map(|row| {
            builds.set(builds.get() + 1);
            (row.id, false)
        }));
        assert_eq!(builds.get(), count);
        assert!(rejected.is_empty());
        let mut demand = Demand::default();
        let mut expected_retained = HashSet::new();
        for step in 0..64usize {
            let start = (step * 3) % (count - 48);
            // Fixed selected, duplicate, unavailable/missing and a sliding
            // viewport. Candidate count is identical for every library size.
            let candidates: Vec<_> = [rows[count - 1].id, id(count + 50), rows[start].id]
                .into_iter()
                .chain(rows[start..start + 48].iter().map(|row| row.id))
                .collect();
            let accesses = Cell::new(0usize);
            let wanted = projection.prioritize_available(candidates.iter().copied(), |index| {
                accesses.set(accesses.get() + 1);
                rows.get(index).copied()
            });
            assert!(accesses.get() <= candidates.len() && accesses.get() <= MAX_ARTWORK);
            // Independent oracle over the real rows (not the index or helper
            // availability method), preserving exact priority and dedup.
            let mut seen = HashSet::new();
            let expected: Vec<_> = candidates
                .iter()
                .filter_map(|id| {
                    let item = rows.iter().find(|row| row.id == *id)?;
                    match (item.reference, item.availability) {
                        (_, Availability::Unavailable) | (true, Availability::Unknown) => None,
                        _ if seen.insert(*id) => Some(*id),
                        _ => None,
                    }
                })
                .take(MAX_ARTWORK)
                .collect();
            assert_eq!(wanted, expected);
            demand.set(wanted);
            let old_count = expected_retained.len();
            let prunes = Cell::new(0usize);
            let departed: HashSet<_> = projection
                .take_departed(|id| {
                    prunes.set(prunes.get() + 1);
                    demand.wants(id)
                })
                .into_iter()
                .collect();
            let expected_departed: HashSet<_> =
                expected_retained.iter().copied().filter(|id| !demand.wants(*id)).collect();
            assert_eq!(departed, expected_departed);
            assert_eq!(prunes.get(), old_count);
            assert!(accesses.get() + prunes.get() <= 2 * MAX_ARTWORK);
            expected_retained.retain(|id| demand.wants(*id));
            // Only part of requested art actually loaded; queue completions
            // do not invent retained image IDs for missing/deferred work.
            while demand.ready() {
                let batch = demand.take_batch();
                assert!(batch.len() <= BATCH);
                for id in batch {
                    if id.as_u128().is_multiple_of(2) {
                        assert!(projection.record_image(id, true));
                        expected_retained.insert(id);
                    }
                }
            }
            assert_eq!(projection.retained_ids().collect::<HashSet<_>>(), expected_retained);
            assert!(expected_retained.len() <= MAX_ARTWORK);
            assert_eq!(builds.get(), count, "scroll/filter order never rebuilds projection");
        }
        projection.clear_retained();
        assert_eq!(projection.retained_ids().count(), 0);
    }
}

#[test]
fn duplicate_ids_and_over_cap_actual_images_are_explicitly_rejected_before_projection_publication() {
    let [a, duplicate, b] = [id(1), id(2), id(3)];
    let rows = [(a, true), (duplicate, true), (b, false), (duplicate, true), (duplicate, true)];
    let (mut projection, rejected) = Projection::from_rows(rows);
    assert_eq!(rejected, vec![1, 3, 4]);
    assert_eq!(projection.retained_ids().collect::<Vec<_>>(), vec![a]);
    assert_eq!(projection.position(a, |index| rows.get(index).map(|row| row.0)), Some(0));
    assert!(projection.position(duplicate, |_| panic!("ambiguous ID must not touch row")).is_none());
    assert!(!projection.record_image(duplicate, true));
    assert!(projection.record_image(b, true));
    let (mut capped, rejected) = Projection::from_rows((0..MAX_ARTWORK + 8).map(|value| (id(value), true)));
    assert_eq!(capped.retained_ids().count(), MAX_ARTWORK);
    assert_eq!(rejected, (MAX_ARTWORK..MAX_ARTWORK + 8).collect::<Vec<_>>());
    assert!(!capped.record_image(id(MAX_ARTWORK), true));
    assert!(capped.record_image(id(0), false));
    assert!(capped.record_image(id(MAX_ARTWORK), true));
    assert_eq!(capped.retained_ids().count(), MAX_ARTWORK);
}

#[test]
fn exact_row_and_availability_are_rechecked_after_reorder_same_length_replacement_and_relock() {
    let original = [row(1), row(2), row(3), row(4)];
    let (old, _) = Projection::from_rows(original.iter().map(|row| (row.id, true)));
    let mut reordered = original;
    reordered.swap(0, 1);
    assert!(old.position(original[0].id, |index| reordered.get(index).map(|row| row.id)).is_none());
    assert!(old.prioritize_available([original[0].id], |index| reordered.get(index).copied()).is_empty());
    let (new, rejected) = Projection::from_rows(reordered.iter().map(|row| (row.id, false)));
    assert!(rejected.is_empty());
    assert_eq!(new.position(original[0].id, |index| reordered.get(index).map(|row| row.id)), Some(1));
    let index = 1;
    reordered[index].reference = true;
    reordered[index].availability = Availability::Unknown;
    assert!(new.prioritize_available([reordered[index].id], |index| reordered.get(index).copied()).is_empty());
    reordered[index].availability = Availability::Available;
    assert_eq!(
        new.prioritize_available([reordered[index].id], |index| reordered.get(index).copied()),
        vec![reordered[index].id]
    );
    // Same-size replacement with a new UUID is never an ABA lookup.
    let stale = reordered[index].id;
    reordered[index].id = id(999);
    assert!(new.position(stale, |index| reordered.get(index).map(|row| row.id)).is_none());
    let hidden = original[2].id;
    let visible: Vec<_> = reordered.iter().filter(|row| row.id != hidden).copied().collect();
    let (mut sealed, _) = Projection::from_rows(visible.iter().map(|row| (row.id, true)));
    assert!(sealed.position(hidden, |_| panic!("sealed UUID must not touch visible row")).is_none());
    assert!(!sealed.retained_ids().any(|id| id == hidden));
    assert!(!sealed.record_image(hidden, true));
    let released = sealed.take_departed(|_| false);
    assert_eq!(released.len(), visible.len());
    assert_eq!(sealed.retained_ids().count(), 0);
    let (recovery, rejected) = Projection::from_rows(std::iter::empty());
    assert!(rejected.is_empty());
    assert_eq!(recovery.retained_ids().count(), 0);
    assert!(recovery.prioritize_available([hidden], |_| panic!("recovery must not query row")).is_empty());
}

#[test]
fn unchanged_demand_still_prunes_actual_cached_images_from_a_new_projection() {
    let [first, second, old] = [id(1), id(2), id(3)];
    let mut demand = Demand::default();
    assert!(demand.set(vec![first, second]));
    let (mut rebuilt, _) = Projection::from_rows([(first, true), (second, false), (old, true)]);
    assert!(!demand.set(vec![first, second]));
    assert_eq!(rebuilt.take_departed(|id| demand.wants(id)), vec![old]);
    assert_eq!(rebuilt.retained_ids().collect::<Vec<_>>(), vec![first]);
    assert!(rebuilt.record_image(first, false));
    assert_eq!(rebuilt.retained_ids().count(), 0);
}
