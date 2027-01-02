//! Rank and schedule labels for one current, redacted logical wall projection.
//! Pure data, not a native view cache or authority to access any wallpaper.

use std::collections::{HashMap, HashSet};

use crate::model::{ItemId, Playlist, PlaylistSchedule};

#[derive(Default)]
pub(super) struct PlaylistRows {
    ranks: HashMap<ItemId, usize>,
    schedule: HashMap<ItemId, String>,
    current: Option<ItemId>,
}

impl PlaylistRows {
    pub fn project(
        playlist: Option<&Playlist>,
        visible: &HashSet<ItemId>,
        current: Option<ItemId>,
        translate: impl Fn(&str) -> String,
    ) -> Self {
        let Some(playlist) = playlist else { return Self::default() };
        // Rank is the ordinal in the full playlist, not the ordinal in a
        // search/filter result. Only store metadata of actually projected IDs.
        let ranks: HashMap<_, _> = playlist
            .items
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, id)| visible.contains(id))
            .map(|(at, id)| (id, at))
            .collect();
        let mut labels: HashMap<ItemId, Vec<String>> = HashMap::new();
        match &playlist.schedule {
            PlaylistSchedule::Daily { slots } => {
                let time = |minute: u16| format!("{:02}:{:02}", minute / 60, minute % 60);
                for (at, slot) in slots.iter().enumerate() {
                    if !ranks.contains_key(&slot.item) {
                        continue;
                    }
                    // Use the next actual slot, even if its item is filtered.
                    let end = slots.get(at + 1).map_or(1440, |next| next.start_minute);
                    labels.entry(slot.item).or_default().push(format!("{}–{}", time(slot.start_minute), time(end)));
                }
            }
            PlaylistSchedule::Weekly { days } => {
                for (day, id) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].into_iter().zip(days) {
                    if let Some(id) = id
                        && ranks.contains_key(id)
                    {
                        labels.entry(*id).or_default().push(translate(day));
                    }
                }
            }
            _ => {}
        }
        let current = current.filter(|id| ranks.contains_key(id));
        let schedule = labels.into_iter().map(|(id, labels)| (id, labels.join(" · "))).collect();
        Self { ranks, schedule, current }
    }

    pub fn row(&self, id: ItemId) -> (Option<usize>, Option<&str>, bool) {
        (self.ranks.get(&id).copied(), self.schedule.get(&id).map(String::as_str), self.current == Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DailySlot;
    use std::cell::Cell;
    use uuid::Uuid;

    fn fixture(count: usize) -> Playlist {
        let items: Vec<_> = (1..=count).map(|id| Uuid::from_u128(u128::try_from(id).unwrap())).collect();
        serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(10_001),
            "name": "Synthetic playlist",
            "items": items
        }))
        .unwrap()
    }

    #[test]
    fn large_filtered_playlists_preserve_real_ranks_across_many_viewport_reads_and_reorder() {
        for count in [128usize, 512, 1000] {
            let mut list = fixture(count);
            let visible: HashSet<_> = list.items.iter().copied().skip(1).step_by(2).collect();
            let current = list.items[count - 1];
            let removed = list.items[0];
            let calls = Cell::new(0);
            let translate = |day: &str| {
                calls.set(calls.get() + 1);
                day.to_owned()
            };
            list.schedule = PlaylistSchedule::Weekly { days: [Some(current); 7] };
            let old = PlaylistRows::project(Some(&list), &visible, Some(current), translate);
            assert_eq!(calls.get(), 7);
            assert_eq!(old.ranks.len(), count / 2);
            assert_eq!(old.schedule.len(), 1);
            let actual_label = old.row(current).1.unwrap().as_ptr();
            for offset in 0..100 {
                for at in offset % count..(offset % count + 12).min(count) {
                    let id = list.items[at];
                    assert_eq!(old.row(id).0, visible.contains(&id).then_some(at));
                }
                let row = old.row(current);
                assert_eq!(row, (Some(count - 1), Some("Mon · Tue · Wed · Thu · Fri · Sat · Sun"), true));
                assert_eq!(row.1.unwrap().as_ptr(), actual_label); // borrow the same string, no reformat
            }
            assert_eq!(calls.get(), 7);
            assert_eq!(old.row(removed), (None, None, false));
            list.items.reverse();
            let next = PlaylistRows::project(Some(&list), &visible, None, |day| format!("new-{day}"));
            assert_eq!(
                next.row(current),
                (Some(0), Some("new-Mon · new-Tue · new-Wed · new-Thu · new-Fri · new-Sat · new-Sun"), false)
            );
            assert_eq!(next.row(removed), (None, None, false));
            let closed = PlaylistRows::project(None, &visible, Some(current), str::to_owned);
            assert_eq!(closed.row(current), (None, None, false));
        }
    }

    #[test]
    fn daily_boundaries_keep_filtered_slots_and_clear_departed_members() {
        let mut list = fixture(3);
        let [first, hidden, evening] = [list.items[0], list.items[1], list.items[2]];
        let slots = [first, hidden, first, evening]
            .into_iter()
            .enumerate()
            .map(|(at, item)| DailySlot {
                id: Uuid::from_u128(100 + u128::try_from(at).unwrap()),
                start_minute: u16::try_from(at).unwrap() * 60,
                item,
            })
            .collect();
        list.schedule = PlaylistSchedule::Daily { slots };
        let filtered =
            PlaylistRows::project(Some(&list), &[first, evening].into_iter().collect(), Some(hidden), str::to_owned);
        assert_eq!(filtered.row(first), (Some(0), Some("00:00–01:00 · 02:00–03:00"), false));
        assert_eq!(filtered.row(evening), (Some(2), Some("03:00–24:00"), false));
        assert_eq!(filtered.row(hidden), (None, None, false));
        let next = PlaylistRows::project(Some(&list), &[hidden].into_iter().collect(), Some(hidden), str::to_owned);
        assert_eq!(next.row(hidden), (Some(1), Some("01:00–02:00"), true));
        assert_eq!(next.row(first), (None, None, false));
        assert_eq!(next.row(evening), (None, None, false));
    }
}
