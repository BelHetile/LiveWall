use jiff::{SignedDuration, Timestamp, Zoned};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::ItemId;

pub type PlaylistId = Uuid;
pub type EntryId = Uuid;

pub const DAY_MINUTES: u16 = 1440;
pub const WEEK_DAYS: usize = 7;
const DEFAULT_MINUTES: u32 = 30;

fn default_minutes() -> u32 {
    return DEFAULT_MINUTES;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Change {
    #[default]
    Timer,
    TimeOfDay,
    DayOfWeek,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: EntryId,
    pub item: ItemId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Playlist {
    pub id: PlaylistId,
    pub name: String,
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub change: Change,
    #[serde(default = "default_minutes")]
    pub minutes: u32,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub on_video_end: bool,
    #[serde(default)]
    pub while_paused: bool,
    #[serde(default)]
    pub begin_first: bool,
    #[serde(default)]
    pub intro: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<proto::Transition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<proto::KeyCombo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<EntryId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Clock {
    #[default]
    Idle,
    Due {
        at: Timestamp,
    },
    Left {
        seconds: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub playlist: PlaylistId,
    pub entry: EntryId,
    #[serde(default)]
    pub round: Vec<EntryId>,
    #[serde(default)]
    pub clock: Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooMany;

impl Clock {
    pub fn freeze(self, now: Timestamp) -> Clock {
        return match self {
            Clock::Due { at } => Clock::Left {
                seconds: at.duration_since(now).as_secs_f64().max(0.0),
            },
            other => other,
        };
    }

    pub fn thaw(self, now: Timestamp) -> Clock {
        return match self {
            Clock::Left { seconds } => {
                let left = SignedDuration::try_from_secs_f64(seconds.max(0.0))
                    .unwrap_or(SignedDuration::ZERO);
                Clock::Due {
                    at: now.checked_add(left).unwrap_or(now),
                }
            }
            other => other,
        };
    }
}

impl Playlist {
    pub fn new(name: String) -> Self {
        return Self {
            id: Uuid::new_v4(),
            name,
            entries: Vec::new(),
            change: Change::Timer,
            minutes: DEFAULT_MINUTES,
            shuffle: false,
            on_video_end: false,
            while_paused: false,
            begin_first: false,
            intro: false,
            transition: None,
            hotkey: None,
            last: None,
        };
    }

    pub fn follows_schedule(&self) -> bool {
        return matches!(self.change, Change::TimeOfDay | Change::DayOfWeek);
    }

    pub fn entry(&self, id: EntryId) -> Option<&Entry> {
        return self.entries.iter().find(|entry| entry.id == id);
    }

    pub fn item_of(&self, id: EntryId) -> Option<ItemId> {
        return self.entry(id).map(|entry| entry.item);
    }

    fn index(&self, id: EntryId) -> Option<usize> {
        return self.entries.iter().position(|entry| entry.id == id);
    }

    pub fn normalize(&mut self) {
        self.minutes = self.minutes.clamp(1, u32::from(DAY_MINUTES));
        if self.change != Change::TimeOfDay {
            for entry in &mut self.entries {
                entry.ends = None;
            }
        }
        if let Some(last) = self.entries.last_mut() {
            last.ends = None;
        }
        let mut previous = 0u16;
        for entry in &mut self.entries {
            let Some(ends) = entry.ends else {
                continue;
            };
            if ends == 0 || ends >= DAY_MINUTES || ends <= previous {
                entry.ends = None;
            } else {
                previous = ends;
            }
        }
        if !self.begin_first {
            self.intro = false;
        }
    }

    pub fn playable(&self, show: &dyn Fn(ItemId) -> bool) -> usize {
        return self.entries.iter().filter(|entry| show(entry.item)).count();
    }

    pub fn pool(&self, show: &dyn Fn(ItemId) -> bool) -> Vec<EntryId> {
        let all: Vec<EntryId> = self
            .entries
            .iter()
            .filter(|entry| show(entry.item))
            .map(|entry| entry.id)
            .collect();
        if self.change == Change::Timer
            && self.begin_first
            && self.intro
            && let Some(first) = self.entries.first()
        {
            let rest: Vec<EntryId> = all.iter().copied().filter(|id| *id != first.id).collect();
            if !rest.is_empty() {
                return rest;
            }
        }
        return all;
    }

    pub fn start(
        &self,
        show: &dyn Fn(ItemId) -> bool,
        pick: &mut dyn FnMut(usize) -> usize,
    ) -> Option<EntryId> {
        if self.change == Change::Timer && self.begin_first {
            return self
                .entries
                .iter()
                .find(|entry| show(entry.item))
                .map(|entry| entry.id);
        }
        if let Some(last) = self.last
            && self.entry(last).is_some_and(|entry| show(entry.item))
        {
            return Some(last);
        }
        let pool = self.pool(show);
        if pool.is_empty() {
            return None;
        }
        if self.shuffle {
            return pool.get(pick(pool.len())).copied();
        }
        return pool.first().copied();
    }

    pub fn step(
        &self,
        run: &mut Run,
        step: Step,
        show: &dyn Fn(ItemId) -> bool,
        pick: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        let pool = self.pool(show);
        let before = run.entry;
        let next = if self.shuffle {
            self.shuffled(run, step, &pool, pick)
        } else {
            self.sorted(run.entry, step, &pool, pick)
        };
        if let Some(next) = next {
            run.entry = next;
        }
        return run.entry != before;
    }

    fn sorted(
        &self,
        current: EntryId,
        step: Step,
        pool: &[EntryId],
        pick: &mut dyn FnMut(usize) -> usize,
    ) -> Option<EntryId> {
        if step == Step::Random {
            let others: Vec<EntryId> = pool.iter().copied().filter(|id| *id != current).collect();
            if others.is_empty() {
                return None;
            }
            return others.get(pick(others.len())).copied();
        }
        let Some(at) = self.index(current) else {
            return match step {
                Step::Next => pool.first().copied(),
                Step::Previous | Step::Random => None,
            };
        };
        let len = self.entries.len();
        return (1..len)
            .map(|offset| match step {
                Step::Previous => (at + len - offset) % len,
                Step::Next | Step::Random => (at + offset) % len,
            })
            .map(|index| self.entries[index].id)
            .find(|id| pool.contains(id));
    }

    fn shuffled(
        &self,
        run: &mut Run,
        step: Step,
        pool: &[EntryId],
        pick: &mut dyn FnMut(usize) -> usize,
    ) -> Option<EntryId> {
        let at = run.round.iter().position(|id| *id == run.entry);
        if step == Step::Previous {
            let at = at?;
            return run.round[..at]
                .iter()
                .rev()
                .copied()
                .find(|id| pool.contains(id));
        }
        let from = at.map_or(0, |at| at + 1);
        if let Some(next) = run.round[from..]
            .iter()
            .copied()
            .find(|id| pool.contains(id))
        {
            return Some(next);
        }
        if pool.is_empty() {
            return None;
        }
        let mut round = pool.to_vec();
        for index in (1..round.len()).rev() {
            let other = pick(index + 1).min(index);
            round.swap(index, other);
        }
        let current = self.item_of(run.entry);
        if round.len() > 1 && current.is_some() && self.item_of(round[0]) == current {
            let last = round.len() - 1;
            round.swap(0, last);
        }
        let first = round[0];
        run.round = round;
        return Some(first);
    }

    pub fn slots(&self) -> Vec<(EntryId, u16, u16)> {
        let len = self.entries.len();
        let mut slots = Vec::with_capacity(len);
        let mut start = 0u32;
        let mut group: Vec<EntryId> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            group.push(entry.id);
            let end = match entry.ends {
                Some(ends) => u32::from(ends),
                None if index + 1 == len => u32::from(DAY_MINUTES),
                None => continue,
            };
            let span = end.saturating_sub(start);
            let count = u32::try_from(group.len()).unwrap_or(u32::MAX);
            for (position, id) in group.drain(..).enumerate() {
                let position = u32::try_from(position).unwrap_or(u32::MAX);
                let from = start + span * position / count;
                let to = start + span * (position + 1) / count;
                slots.push((id, minutes(from), minutes(to)));
            }
            start = start.max(end);
        }
        return slots;
    }

    pub fn days(&self) -> Vec<(EntryId, u8)> {
        let entries = &self.entries[..self.entries.len().min(WEEK_DAYS)];
        let count = entries.len();
        let mut left = WEEK_DAYS;
        return entries
            .iter()
            .enumerate()
            .map(|(rank, entry)| {
                let share = left / (count - rank);
                left -= share;
                return (entry.id, u8::try_from(share).unwrap_or(u8::MAX));
            })
            .collect();
    }

    pub fn scheduled(
        &self,
        now: &Zoned,
        first_weekday: u8,
        show: &dyn Fn(ItemId) -> bool,
    ) -> Option<EntryId> {
        let (ids, at): (Vec<EntryId>, usize) = match self.change {
            Change::TimeOfDay => {
                let slots = self.slots();
                let minute = u16::try_from(i16::from(now.hour()) * 60 + i16::from(now.minute()))
                    .unwrap_or(0);
                let at = slots
                    .iter()
                    .position(|(_, from, to)| *from <= minute && minute < *to)?;
                (slots.iter().map(|(id, _, _)| *id).collect(), at)
            }
            Change::DayOfWeek => {
                let days = self.days();
                let today = i32::from(now.weekday().to_sunday_one_offset());
                let offset =
                    usize::try_from((today - i32::from(first_weekday)).rem_euclid(7)).unwrap_or(0);
                let mut covered = 0usize;
                let at = days.iter().position(|(_, share)| {
                    covered += usize::from(*share);
                    return offset < covered;
                })?;
                (days.iter().map(|(id, _)| *id).collect(), at)
            }
            Change::Timer | Change::Manual => return None,
        };
        let len = ids.len();
        return (0..len)
            .map(|offset| ids[(at + offset) % len])
            .find(|id| self.item_of(*id).is_some_and(show));
    }

    pub fn next_change(&self, now: &Zoned) -> Option<Timestamp> {
        let tomorrow = || {
            return now
                .date()
                .tomorrow()
                .ok()?
                .at(0, 0, 0, 0)
                .to_zoned(now.time_zone().clone())
                .ok()
                .map(|zoned| zoned.timestamp());
        };
        let candidate = match self.change {
            Change::TimeOfDay => {
                let seconds = i32::from(now.hour()) * 3600
                    + i32::from(now.minute()) * 60
                    + i32::from(now.second());
                let later = self
                    .slots()
                    .iter()
                    .map(|(_, from, _)| *from)
                    .filter(|from| i32::from(*from) * 60 > seconds)
                    .min();
                match later {
                    Some(from) => {
                        let hour = i8::try_from(from / 60).unwrap_or(0);
                        let minute = i8::try_from(from % 60).unwrap_or(0);
                        let ambiguous = now
                            .time_zone()
                            .to_ambiguous_timestamp(now.date().at(hour, minute, 0, 0));
                        let current = now.timestamp();
                        ambiguous
                            .compatible()
                            .ok()
                            .filter(|start| *start > current)
                            .or_else(|| ambiguous.later().ok())
                            .filter(|start| *start > current)
                            .or_else(tomorrow)
                    }
                    None => tomorrow(),
                }
            }
            Change::DayOfWeek => tomorrow(),
            Change::Timer | Change::Manual => return None,
        }?;
        let transition = now
            .time_zone()
            .following(now.timestamp())
            .next()
            .map(|transition| transition.timestamp());
        return Some(transition.map_or(candidate, |transition| transition.min(candidate)));
    }

    pub fn remove(&mut self, entries: &[EntryId]) {
        self.entries.retain(|entry| !entries.contains(&entry.id));
        self.normalize();
    }

    pub fn insert(&mut self, items: &[ItemId], at: Option<usize>) -> Result<Vec<EntryId>, TooMany> {
        if self.change == Change::DayOfWeek && self.entries.len() + items.len() > WEEK_DAYS {
            return Err(TooMany);
        }
        let len = self.entries.len();
        let at = at.unwrap_or(len).min(len);
        let fresh: Vec<Entry> = items
            .iter()
            .map(|item| Entry {
                id: Uuid::new_v4(),
                item: *item,
                ends: None,
            })
            .collect();
        let ids = fresh.iter().map(|entry| entry.id).collect();
        self.entries.splice(at..at, fresh);
        self.normalize();
        return Ok(ids);
    }

    pub fn reorder(&mut self, entries: &[EntryId], to: usize) {
        let to = to.min(self.entries.len());
        let ahead = self.entries[..to]
            .iter()
            .filter(|entry| entries.contains(&entry.id))
            .count();
        let (moved, kept): (Vec<Entry>, Vec<Entry>) = self
            .entries
            .drain(..)
            .partition(|entry| entries.contains(&entry.id));
        self.entries = kept;
        let at = to - ahead;
        self.entries.splice(at..at, moved);
        self.normalize();
    }
}

impl Run {
    pub fn repair(
        &mut self,
        before: &Playlist,
        after: &Playlist,
        show: &dyn Fn(ItemId) -> bool,
        pick: &mut dyn FnMut(usize) -> usize,
    ) {
        self.round.retain(|id| after.entry(*id).is_some());
        if after.shuffle && !self.round.is_empty() {
            let fresh: Vec<EntryId> = after
                .entries
                .iter()
                .filter(|entry| before.entry(entry.id).is_none())
                .map(|entry| entry.id)
                .collect();
            for id in fresh {
                let from = self
                    .round
                    .iter()
                    .position(|existing| *existing == self.entry)
                    .map_or(0, |at| at + 1);
                let room = self.round.len() - from + 1;
                let at = from + pick(room).min(room - 1);
                self.round.insert(at, id);
            }
        }
        if after.entry(self.entry).is_some() {
            return;
        }
        let Some(at) = before.index(self.entry) else {
            return;
        };
        let len = before.entries.len();
        let follower = (1..len)
            .map(|offset| &before.entries[(at + offset) % len])
            .find(|entry| after.entry(entry.id).is_some() && show(entry.item))
            .map(|entry| entry.id);
        if let Some(follower) = follower {
            self.entry = follower;
        }
    }
}

fn minutes(value: u32) -> u16 {
    return u16::try_from(value).unwrap_or(DAY_MINUTES);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn playlist(count: usize) -> Playlist {
        let mut playlist = Playlist::new("P".into());
        let items: Vec<ItemId> = (0..count).map(|_| Uuid::new_v4()).collect();
        playlist.insert(&items, None).expect("insert");
        return playlist;
    }

    fn ids(playlist: &Playlist) -> Vec<EntryId> {
        return playlist.entries.iter().map(|entry| entry.id).collect();
    }

    fn run(playlist: &Playlist, entry: EntryId) -> Run {
        return Run {
            playlist: playlist.id,
            entry,
            round: Vec::new(),
            clock: Clock::Idle,
        };
    }

    fn all(_: ItemId) -> bool {
        return true;
    }

    fn sequence(values: &[usize]) -> impl FnMut(usize) -> usize + '_ {
        let mut index = 0;
        return move |bound| {
            let value = values[index % values.len()];
            index += 1;
            return value % bound.max(1);
        };
    }

    fn zoned(text: &str) -> Zoned {
        return text.parse().expect("zoned");
    }

    #[test]
    fn sorted_steps_wrap_both_ways() {
        let list = playlist(3);
        let order = ids(&list);
        let mut pick = sequence(&[0]);
        let mut current = run(&list, order[2]);
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert_eq!(current.entry, order[0]);
        assert!(list.step(&mut current, Step::Previous, &all, &mut pick));
        assert_eq!(current.entry, order[2]);
        assert!(list.step(&mut current, Step::Random, &all, &mut pick));
        assert_ne!(current.entry, order[2]);
    }

    #[test]
    fn shuffle_round_shows_every_entry_once() {
        let mut list = playlist(6);
        list.shuffle = true;
        let mut pick = sequence(&[3, 1, 4, 1, 5, 9, 2, 6]);
        let mut current = run(&list, list.entries[0].id);
        let mut seen = Vec::new();
        for _ in 0..6 {
            assert!(list.step(&mut current, Step::Next, &all, &mut pick));
            seen.push(current.entry);
        }
        let unique: BTreeSet<EntryId> = seen.iter().copied().collect();
        assert_eq!(unique.len(), 6);
        let round = current.round.clone();
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert_ne!(current.entry, seen[5]);
        assert_ne!(current.round, round);
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert!(list.step(&mut current, Step::Previous, &all, &mut pick));
        assert_eq!(current.entry, current.round[0]);
        assert!(!list.step(&mut current, Step::Previous, &all, &mut pick));
    }

    #[test]
    fn new_round_does_not_start_with_the_shown_item() {
        let mut list = playlist(2);
        list.shuffle = true;
        let order = ids(&list);
        let mut current = run(&list, order[1]);
        current.round = order.clone();
        let mut pick = sequence(&[1]);
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert_eq!(current.entry, order[0]);
        assert_eq!(current.round, vec![order[0], order[1]]);
    }

    #[test]
    fn duplicates_are_separate_entries() {
        let mut list = playlist(1);
        let item = list.entries[0].item;
        list.insert(&[item, item], None).expect("insert");
        assert_eq!(list.entries.len(), 3);
        assert_eq!(list.playable(&all), 3);
        let order = ids(&list);
        let mut current = run(&list, order[0]);
        let mut pick = sequence(&[0]);
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert_eq!(current.entry, order[1]);
        assert_eq!(list.item_of(current.entry), Some(item));
    }

    #[test]
    fn unshowable_entries_are_skipped() {
        let list = playlist(4);
        let order = ids(&list);
        let hidden = list.entries[1].item;
        let show = move |item: ItemId| item != hidden;
        let mut pick = sequence(&[0]);
        let mut current = run(&list, order[0]);
        assert!(list.step(&mut current, Step::Next, &show, &mut pick));
        assert_eq!(current.entry, order[2]);
        assert!(list.step(&mut current, Step::Previous, &show, &mut pick));
        assert_eq!(current.entry, order[0]);
        assert_eq!(list.playable(&show), 3);
        assert!(!list.pool(&show).contains(&order[1]));
    }

    #[test]
    fn start_follows_begin_first_last_and_intro() {
        let mut list = playlist(3);
        let order = ids(&list);
        let mut pick = sequence(&[2]);
        assert_eq!(list.start(&all, &mut pick), Some(order[0]));
        list.last = Some(order[1]);
        assert_eq!(list.start(&all, &mut pick), Some(order[1]));
        list.begin_first = true;
        list.intro = true;
        assert_eq!(list.start(&all, &mut pick), Some(order[0]));
        assert_eq!(list.pool(&all), vec![order[1], order[2]]);
        let mut current = run(&list, order[2]);
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert_eq!(current.entry, order[1]);
        list.begin_first = false;
        list.normalize();
        assert!(!list.intro);
        assert_eq!(list.pool(&all).len(), 3);
    }

    #[test]
    fn removed_current_entry_moves_to_its_follower() {
        let before = playlist(4);
        let order = ids(&before);
        let mut after = before.clone();
        after.remove(&[order[1], order[2]]);
        let mut current = run(&before, order[1]);
        current.round = order.clone();
        let mut pick = sequence(&[0]);
        current.repair(&before, &after, &all, &mut pick);
        assert_eq!(current.entry, order[3]);
        assert_eq!(current.round, vec![order[0], order[3]]);
        let mut last = run(&before, order[3]);
        let mut end = before.clone();
        end.remove(&[order[3]]);
        last.repair(&before, &end, &all, &mut pick);
        assert_eq!(last.entry, order[0]);
    }

    #[test]
    fn repair_adds_new_entries_to_the_rest_of_the_round() {
        let mut before = playlist(3);
        before.shuffle = true;
        let order = ids(&before);
        let mut after = before.clone();
        let added = after.insert(&[Uuid::new_v4()], None).expect("insert");
        let mut current = run(&before, order[1]);
        current.round = order.clone();
        let mut pick = sequence(&[0]);
        current.repair(&before, &after, &all, &mut pick);
        assert_eq!(current.round, vec![order[0], order[1], added[0], order[2]]);
    }

    #[test]
    fn equal_slots_share_the_day() {
        let mut list = playlist(3);
        list.change = Change::TimeOfDay;
        let slots: Vec<(u16, u16)> = list.slots().iter().map(|(_, a, b)| (*a, *b)).collect();
        assert_eq!(slots, vec![(0, 480), (480, 960), (960, 1440)]);
        let order = ids(&list);
        assert_eq!(
            list.scheduled(&zoned("2026-12-27T08:00[UTC]"), 1, &all),
            Some(order[1])
        );
        assert_eq!(
            list.scheduled(&zoned("2026-12-27T07:59[UTC]"), 1, &all),
            Some(order[0])
        );
        let hidden = list.entries[1].item;
        let show = move |item: ItemId| item != hidden;
        assert_eq!(
            list.scheduled(&zoned("2026-12-27T09:00[UTC]"), 1, &show),
            Some(order[2])
        );
    }

    #[test]
    fn edited_slot_ends_split_the_rest() {
        let mut list = playlist(4);
        list.change = Change::TimeOfDay;
        list.entries[0].ends = Some(360);
        list.entries[2].ends = Some(300);
        list.entries[3].ends = Some(1000);
        list.normalize();
        assert_eq!(list.entries[2].ends, None);
        assert_eq!(list.entries[3].ends, None);
        let slots: Vec<(u16, u16)> = list.slots().iter().map(|(_, a, b)| (*a, *b)).collect();
        assert_eq!(slots, vec![(0, 360), (360, 720), (720, 1080), (1080, 1440)]);
        list.change = Change::Manual;
        list.normalize();
        assert!(list.entries.iter().all(|entry| entry.ends.is_none()));
    }

    #[test]
    fn next_slot_change_today_then_tomorrow() {
        let mut list = playlist(2);
        list.change = Change::TimeOfDay;
        let now = zoned("2026-12-27T08:00[UTC]");
        assert_eq!(
            list.next_change(&now),
            Some(zoned("2026-12-27T12:00[UTC]").timestamp())
        );
        let late = zoned("2026-12-27T13:00[UTC]");
        assert_eq!(
            list.next_change(&late),
            Some(zoned("2026-12-28T00:00[UTC]").timestamp())
        );
        list.change = Change::Timer;
        assert_eq!(list.next_change(&now), None);
    }

    #[test]
    fn three_entries_share_the_week() {
        let mut list = playlist(3);
        list.change = Change::DayOfWeek;
        let shares: Vec<u8> = list.days().iter().map(|(_, days)| *days).collect();
        assert_eq!(shares, vec![2, 2, 3]);
        let order = ids(&list);
        let monday = zoned("2026-12-28T10:00[UTC]");
        assert_eq!(list.scheduled(&monday, 2, &all), Some(order[0]));
        let wednesday = zoned("2026-12-30T10:00[UTC]");
        assert_eq!(list.scheduled(&wednesday, 2, &all), Some(order[1]));
        let sunday = zoned("2026-12-27T10:00[UTC]");
        assert_eq!(list.scheduled(&sunday, 2, &all), Some(order[2]));
        assert_eq!(list.scheduled(&sunday, 1, &all), Some(order[0]));
        assert_eq!(
            list.next_change(&monday),
            Some(zoned("2026-12-29T00:00[UTC]").timestamp())
        );
    }

    #[test]
    fn day_of_week_refuses_an_eighth_entry() {
        let mut list = playlist(7);
        list.change = Change::DayOfWeek;
        assert_eq!(list.insert(&[Uuid::new_v4()], None), Err(TooMany));
        assert_eq!(list.entries.len(), 7);
    }

    #[test]
    fn clock_change_days_use_wall_clock_times() {
        let mut list = playlist(4);
        list.change = Change::TimeOfDay;
        list.entries[0].ends = Some(150);
        list.entries[1].ends = Some(600);
        list.entries[2].ends = Some(1200);
        let order = ids(&list);
        let before_gap = zoned("2026-03-08T01:30[America/New_York]");
        assert_eq!(
            list.next_change(&before_gap),
            Some(zoned("2026-03-08T03:00[America/New_York]").timestamp())
        );
        let after_gap = zoned("2026-03-08T03:00[America/New_York]");
        assert_eq!(list.scheduled(&after_gap, 1, &all), Some(order[1]));
        assert_eq!(
            list.next_change(&after_gap),
            Some(zoned("2026-03-08T10:00[America/New_York]").timestamp())
        );
        let fall = zoned("2026-11-01T09:00[America/New_York]");
        assert_eq!(
            list.next_change(&fall),
            Some(zoned("2026-11-01T10:00[America/New_York]").timestamp())
        );
    }

    #[test]
    fn repeated_hour_slot_start_is_never_in_the_past() {
        let mut list = playlist(2);
        list.change = Change::TimeOfDay;
        list.entries[0].ends = Some(150);
        let second: Timestamp = "2026-10-25T01:10:00Z".parse().expect("second pass");
        let now = second.in_tz("Europe/Berlin").expect("zone");
        assert_eq!(
            list.next_change(&now),
            Some("2026-10-25T01:30:00Z".parse().expect("expected"))
        );
        let first: Timestamp = "2026-10-25T00:10:00Z".parse().expect("first pass");
        let now = first.in_tz("Europe/Berlin").expect("zone");
        assert_eq!(
            list.next_change(&now),
            Some("2026-10-25T00:30:00Z".parse().expect("expected"))
        );
    }

    #[test]
    fn freeze_and_thaw_keep_the_time_left() {
        let now: Timestamp = "2026-12-27T10:00:00Z".parse().expect("now");
        let at = now + SignedDuration::from_secs(600);
        let frozen = Clock::Due { at }.freeze(now);
        assert_eq!(frozen, Clock::Left { seconds: 600.0 });
        assert_eq!(frozen.freeze(now), frozen);
        let later = now + SignedDuration::from_secs(3600);
        assert_eq!(
            frozen.thaw(later),
            Clock::Due {
                at: later + SignedDuration::from_secs(600)
            }
        );
        assert_eq!(Clock::Idle.freeze(now), Clock::Idle);
        assert_eq!(Clock::Idle.thaw(now), Clock::Idle);
        assert_eq!(Clock::Due { at }.thaw(now), Clock::Due { at });
    }

    #[test]
    fn overdue_timer_steps_once() {
        let list = playlist(3);
        let order = ids(&list);
        let now: Timestamp = "2026-12-27T10:00:00Z".parse().expect("now");
        let overdue = now - SignedDuration::from_hours(5);
        let frozen = Clock::Due { at: overdue }.freeze(now);
        assert_eq!(frozen, Clock::Left { seconds: 0.0 });
        assert_eq!(frozen.thaw(now), Clock::Due { at: now });
        let mut current = run(&list, order[0]);
        let mut pick = sequence(&[0]);
        assert!(list.step(&mut current, Step::Next, &all, &mut pick));
        assert_eq!(current.entry, order[1]);
    }

    #[test]
    fn reorder_moves_entries_to_the_target() {
        let mut list = playlist(4);
        let order = ids(&list);
        list.reorder(&[order[0]], 3);
        assert_eq!(ids(&list), vec![order[1], order[2], order[0], order[3]]);
        list.reorder(&[order[3]], 0);
        assert_eq!(ids(&list), vec![order[3], order[1], order[2], order[0]]);
    }

    #[test]
    fn playlist_round_trips_and_fills_defaults() {
        let list = playlist(2);
        let text = serde_json::to_string(&list).expect("serialize");
        let back: Playlist = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, list);
        let bare: Playlist =
            serde_json::from_str(r#"{"id":"11111111-1111-1111-1111-111111111111","name":"x"}"#)
                .expect("bare");
        assert_eq!(bare.minutes, 30);
        assert_eq!(bare.change, Change::Timer);
        let run: Run = serde_json::from_str(
            r#"{"playlist":"11111111-1111-1111-1111-111111111111","entry":"11111111-1111-1111-1111-111111111111","clock":{"left":{"seconds":5.0}}}"#,
        )
        .expect("run");
        assert_eq!(run.clock, Clock::Left { seconds: 5.0 });
    }
}
