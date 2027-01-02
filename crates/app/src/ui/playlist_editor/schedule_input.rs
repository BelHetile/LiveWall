use std::collections::BTreeMap;

use crate::model::{DailySlot, ItemId};

pub fn parse_minute(input: &str) -> Option<u16> {
    let (hour, minute) = input.trim().split_once(':')?;
    if hour.is_empty()
        || hour.len() > 2
        || minute.len() != 2
        || !hour.bytes().all(|byte| byte.is_ascii_digit())
        || !minute.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let hour: u16 = hour.parse().ok()?;
    let minute: u16 = minute.parse().ok()?;
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

pub fn time(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub fn valid_boundary(slots: &[DailySlot], at: usize, minute: u16) -> bool {
    if at >= slots.len() || minute >= 1440 {
        return false;
    }
    if at == 0 {
        return minute == 0;
    }
    minute > slots[at - 1].start_minute && slots.get(at + 1).is_none_or(|next| minute < next.start_minute)
}

pub struct MemberIndex(BTreeMap<ItemId, usize>);

impl MemberIndex {
    pub fn new(ids: impl Iterator<Item = ItemId>) -> Self {
        let mut positions = BTreeMap::new();
        for (at, id) in ids.enumerate() {
            positions.entry(id).or_insert(at);
        }
        Self(positions)
    }

    pub fn get(&self, id: ItemId) -> Option<usize> {
        self.0.get(&id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn large_schedule_indexes_members_once_and_preserves_duplicate_and_missing_ids() {
        let mut visited = 0;
        let ids = (1_u128..=5000).map(Uuid::from_u128).chain(std::iter::once(Uuid::from_u128(42)));
        let index = MemberIndex::new(ids.inspect(|_| visited += 1));
        assert_eq!(visited, 5001);
        for minute in 0_u128..1440 {
            let at = usize::try_from((minute * 997) % 5000).unwrap();
            assert_eq!(index.get(Uuid::from_u128(at as u128 + 1)), Some(at));
        }
        assert_eq!(index.get(Uuid::from_u128(42)), Some(41));
        assert_eq!(index.get(Uuid::nil()), None);
    }

    #[test]
    fn localized_time_input_and_boundary_edits_match_independent_minute_ranges() {
        let mut seed = std::env::var("LIVEWALL_QA_SEED").map_or(0x261d_9c83_u32, |v| v.parse().expect("decimal seed"));
        assert_ne!(seed, 0);
        println!("reproduce with LIVEWALL_QA_SEED={seed}");
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let mut slots: Vec<_> = (0_u16..8)
            .map(|i| DailySlot {
                id: Uuid::from_u128(u128::from(i + 1)),
                start_minute: i * 180,
                item: Uuid::from_u128(u128::from(i + 9)),
            })
            .collect();
        let mut minutes: Vec<_> = (0_u16..1440).map(|minute| usize::from(minute / 180)).collect();
        for step in 0..2048 {
            let at = (next() as usize) % slots.len();
            let minute = u16::try_from(next() % 1442).unwrap();
            let text = if next() & 1 == 0 { time(minute) } else { format!(" {}:{:02} ", minute / 60, minute % 60) };
            assert_eq!(parse_minute(&text), (minute < 1440).then_some(minute));
            let original = minutes.iter().position(|v| *v == at).unwrap();
            let end = minutes.iter().rposition(|v| *v == at).unwrap() + 1;
            let allowed = (at == 0 && minute == 0)
                || (at > 0 && {
                    let previous = minutes.iter().position(|v| *v == at - 1).unwrap();
                    (previous + 1..end).contains(&usize::from(minute))
                });
            assert_eq!(valid_boundary(&slots, at, minute), allowed);
            if allowed && at > 0 {
                let new = usize::from(minute);
                if new < original {
                    minutes[new..original].fill(at);
                } else {
                    minutes[original..new].fill(at - 1);
                }
                slots[at].start_minute = minute;
            }
            for (i, slot) in slots.iter().enumerate() {
                assert_eq!(
                    usize::from(slot.start_minute),
                    minutes.iter().position(|v| *v == i).unwrap(),
                    "step {step}"
                );
            }
        }
    }
}
