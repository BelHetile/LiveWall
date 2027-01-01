//! Bounded seeded, cross-domain schedule/membership/save-restore model exercise.
//! The seed can be replayed independently of the scheduled workflow.
use std::collections::BTreeSet;

use crate::model::{
    CalendarKey, CalendarSlot, DailySlot, ItemId, Library, PlaylistEdit, PlaylistError, PlaylistSchedule,
};
use crate::{fixture_library, store};
use uuid::Uuid;

const DEFAULT_SEED: u32 = 0xa2f9_61b7;
const STEPS: usize = 320;
const MAX_MINUTE: u16 = 1440;

struct Rng(u32);

impl Rng {
    fn choose(&mut self, len: usize) -> usize {
        assert!(len > 0);
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        usize::try_from(self.0).unwrap() % len
    }
}

fn seed() -> u32 {
    let seed = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(seed, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("calendar property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn new_daily(rng: &mut Rng, members: &[ItemId], step: usize) -> PlaylistSchedule {
    let mut slots = Vec::new();
    if !members.is_empty() {
        let count = rng.choose(12) + 1;
        let mut times = BTreeSet::from([0_u16]);
        let mut available: Vec<u16> = (1..MAX_MINUTE).collect();
        for _ in 1..count {
            let at = rng.choose(available.len());
            times.insert(available.swap_remove(at));
        }
        for (index, start_minute) in times.into_iter().enumerate() {
            let item = members[rng.choose(members.len())];
            let id = Uuid::from_u128(u128::try_from(step * 16 + index + 1).unwrap());
            slots.push(DailySlot { id, start_minute, item });
        }
    }
    PlaylistSchedule::Daily { slots }
}

fn new_weekly(rng: &mut Rng, members: &[ItemId]) -> PlaylistSchedule {
    let days = std::array::from_fn(|_| members.get(rng.choose(members.len() + 1)).copied());
    PlaylistSchedule::Weekly { days }
}

fn new_members(rng: &mut Rng, universe: &[ItemId]) -> (Vec<ItemId>, Vec<ItemId>) {
    let attempts = rng.choose(universe.len() * 2 + 1);
    let supplied: Vec<_> = (0..attempts).map(|_| universe[rng.choose(universe.len())]).collect();
    let mut expected = Vec::new();
    for item in &supplied {
        if !expected.contains(item) {
            expected.push(*item);
        }
    }
    (supplied, expected)
}

fn expected_after_members_changed(schedule: &PlaylistSchedule, members: &[ItemId]) -> PlaylistSchedule {
    match schedule {
        PlaylistSchedule::Daily { slots } => {
            let mut retained: Vec<_> = slots.iter().filter(|slot| members.contains(&slot.item)).copied().collect();
            if let Some(first) = retained.first_mut() {
                first.start_minute = 0;
            }
            PlaylistSchedule::Daily { slots: retained }
        }
        PlaylistSchedule::Weekly { days } => {
            PlaylistSchedule::Weekly { days: days.map(|day| day.filter(|item| members.contains(item))) }
        }
        PlaylistSchedule::Timer => PlaylistSchedule::Timer,
        PlaylistSchedule::Manual => PlaylistSchedule::Manual,
    }
}

fn assert_clock_lookup(schedule: &PlaylistSchedule, seed: u32, step: usize) {
    match schedule {
        PlaylistSchedule::Daily { slots } => {
            // Expand the independent segment representation to each minute;
            // this checks the production binary-search lookup at every boundary.
            let mut minute_oracle = vec![None; usize::from(MAX_MINUTE)];
            for (index, slot) in slots.iter().enumerate() {
                let from = usize::from(slot.start_minute);
                let until = slots.get(index + 1).map_or(usize::from(MAX_MINUTE), |next| usize::from(next.start_minute));
                let expected = CalendarSlot {
                    key: CalendarKey::Daily { slot_id: slot.id, start_minute: slot.start_minute },
                    item: Some(slot.item),
                };
                assert!(from < until);
                assert!(minute_oracle[from..until].iter().all(Option::is_none));
                minute_oracle[from..until].fill(Some(expected));
            }
            for (minute, expected) in minute_oracle.into_iter().enumerate() {
                let minute = u16::try_from(minute).unwrap();
                assert_eq!(
                    schedule.calendar_slot(step % 7, minute),
                    expected,
                    "seed={seed} step={step} minute={minute}"
                );
            }
        }
        PlaylistSchedule::Weekly { days } => {
            for (day, item) in days.iter().enumerate() {
                for minute in [0, 719, 1439] {
                    assert_eq!(
                        schedule.calendar_slot(day, minute),
                        Some(CalendarSlot { key: CalendarKey::Weekly { day }, item: *item }),
                        "seed={seed} step={step} day={day} minute={minute}"
                    );
                }
            }
        }
        PlaylistSchedule::Timer | PlaylistSchedule::Manual => {
            assert_eq!(schedule.calendar_slot(0, 0), None, "seed={seed} step={step}");
        }
    }
    assert_eq!(schedule.calendar_slot(7, 0), None);
    assert_eq!(schedule.calendar_slot(0, MAX_MINUTE), None);
}

#[test]
fn seeded_calendar_edits_and_restarts_match_the_minute_oracle() {
    let seed = seed();
    let mut rng = Rng(seed);
    let ids: Vec<_> = (1..=24_u128).map(Uuid::from_u128).collect();
    let (mut library, _) = fixture_library(&ids);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calendar-library.json");
    let id = library
        .create_playlist(PlaylistEdit {
            name: Some("Seeded calendar".into()),
            items: Some(ids.clone()),
            ..PlaylistEdit::default()
        })
        .unwrap();
    let (mut members, mut schedule) = (ids.clone(), PlaylistSchedule::Timer);
    for step in 0..STEPS {
        let before = library.clone();
        let original = before.playlist(id).unwrap();
        let revision = original.revision;
        let edit = match step % 8 {
            0..=2 => {
                schedule = match step % 8 {
                    0 => new_daily(&mut rng, &members, step),
                    1 => new_weekly(&mut rng, &members),
                    _ if rng.choose(2) == 0 => PlaylistSchedule::Timer,
                    _ => PlaylistSchedule::Manual,
                };
                Some(PlaylistEdit { schedule: Some(schedule.clone()), ..PlaylistEdit::default() })
            }
            3..=4 => {
                let (input, expected) = new_members(&mut rng, &ids);
                members = expected;
                schedule = expected_after_members_changed(&schedule, &members);
                Some(PlaylistEdit { items: Some(input), ..PlaylistEdit::default() })
            }
            5 => {
                let invalid = PlaylistSchedule::Daily {
                    slots: vec![DailySlot { id: Uuid::nil(), start_minute: 1, item: Uuid::from_u128(u128::MAX) }],
                };
                let edit = PlaylistEdit {
                    name: Some("must not commit".into()),
                    schedule: Some(invalid),
                    ..PlaylistEdit::default()
                };
                assert!(
                    matches!(library.edit_playlist(id, Some(revision), edit), Err(PlaylistError::Invalid(_))),
                    "seed={seed} step={step}"
                );
                assert_eq!(library, before, "invalid edit mutated library seed={seed} step={step}");
                None
            }
            6 => {
                let stale = PlaylistEdit { name: Some("must not commit".into()), ..PlaylistEdit::default() };
                assert_eq!(library.edit_playlist(id, Some(u64::MAX), stale), Err(PlaylistError::Conflict));
                assert_eq!(library, before, "stale revision mutated library seed={seed} step={step}");
                None
            }
            _ => {
                store::save(&path, &library).unwrap();
                let (mut reloaded, warning) = store::load::<Library>(&path);
                assert!(warning.is_none());
                assert!(!reloaded.normalize_playlists(), "valid state required repair seed={seed} step={step}");
                assert_eq!(reloaded, library, "restart lost state seed={seed} step={step}");
                library = reloaded;
                None
            }
        };
        if let Some(edit) = edit {
            library
                .edit_playlist(id, Some(revision), edit)
                .unwrap_or_else(|error| panic!("unexpected edit refusal seed={seed} step={step}: {error:?}"));
        }
        let actual = library.playlist(id).unwrap();
        let changed = original.items != members || original.schedule != schedule;
        assert_eq!(actual.revision, revision + u64::from(changed), "seed={seed} step={step}");
        assert_eq!(actual.items, members, "seed={seed} step={step}");
        assert_eq!(actual.schedule, schedule, "seed={seed} step={step}");
        assert_clock_lookup(&actual.schedule, seed, step);
    }
}

#[test]
fn controlled_calendar_clock_matches_each_minute_through_dst_sleep_and_rollback() {
    use crate::playlist::CivilNow;
    use jiff::{Timestamp, tz::TimeZone};

    let ids = [1, 2, 3, 4, 5, 6, 7].map(Uuid::from_u128);
    let minutes = [0_u16, 75, 135, 195];
    let daily = PlaylistSchedule::Daily {
        slots: minutes
            .into_iter()
            .zip(ids)
            .map(|(start_minute, item)| DailySlot { id: item, start_minute, item })
            .collect(),
    };
    let weekly = PlaylistSchedule::Weekly { days: ids.map(Some) };
    let zone = jiff::tz::db().get("America/New_York").unwrap();
    let stamp = |s: &str| s.parse::<Timestamp>().unwrap().as_second();
    let spring = stamp("2026-03-08T07:00:00Z");
    let autumn = stamp("2026-11-01T06:00:00Z");
    for (schedule, is_weekly) in [(&daily, false), (&weekly, true)] {
        let mut next = None;
        let mut shown = None;
        // Two separate offset transitions, a jump across months of sleep,
        // a clock set back, and a time-zone change at the same instant.
        for (start, count, utc) in [
            (spring - 7 * 86400, 14 * 1440, false),
            (autumn - 7 * 86400, 14 * 1440, false),
            (spring - 3600, 180, false),
            (spring - 3600, 180, true),
        ] {
            let zone = if utc { TimeZone::UTC } else { zone.clone() };
            let mut wakes = 0;
            for step in 0..count {
                let t = start + step * 60;
                let now = Timestamp::from_second(t).unwrap();
                // Epoch day zero is Thursday, UTC-5 standard / UTC-4 in DST.
                let offset = if utc {
                    0
                } else if (spring..autumn).contains(&t) {
                    -4
                } else {
                    -5
                };
                let local = t + offset * 3600;
                let weekday = usize::try_from((local.div_euclid(86400) + 3).rem_euclid(7)).unwrap();
                let minute = u16::try_from(local.rem_euclid(86400) / 60).unwrap();
                let expected =
                    if is_weekly { ids[weekday] } else { ids[minutes.partition_point(|at| *at <= minute) - 1] };
                // On an external clock change the app cancels the previous timer.
                // A late wake uses one present occurrence, never missed events.
                if step == 0 || next.is_none_or(|deadline| now >= deadline) {
                    let clock = CivilNow::at(now, zone.clone());
                    shown = clock.occurrence(schedule).unwrap().1;
                    next = clock.next_boundary_timestamp(schedule);
                    assert!(next.is_some_and(|deadline| deadline > now));
                    wakes += 1;
                }
                assert_eq!(shown, Some(expected), "UTC={now} weekly={is_weekly} offset={offset}");
            }
            // One wake per real change plus midnight / DST; no minute polling.
            assert!(wakes <= (count / 1440 + 1) * if is_weekly { 2 } else { 6 });
        }
    }
}

#[test]
fn one_hour_of_unchanged_calendar_requests_keeps_one_timer() {
    use crate::playlist::CivilAlarm;
    use jiff::Timestamp;
    use std::time::Duration;

    let mut alarm = CivilAlarm::default();
    let boundary = Timestamp::from_second(7_200).unwrap();
    let mut armed = None;
    let mut rebuilds = 0;
    for second in 0..3_600_u32 {
        // Clock reads are not atomic. Simulate different sampling latency each
        // time without sleeping or depending on the machine running this test.
        let wall = Timestamp::new(i64::from(second), i32::try_from(second % 17 * 100_000).unwrap()).unwrap();
        let elapsed = Duration::from_secs(u64::from(second));
        let next = alarm.deadline(elapsed, wall, boundary);
        if armed != Some(next) {
            armed = Some(next);
            rebuilds += 1;
        }
    }
    assert_eq!(rebuilds, 1);
    // A wall-clock jump must not keep an obsolete monotonic deadline even if
    // the next absolute boundary is identical.
    let elapsed = Duration::from_hours(1);
    assert_eq!(alarm.deadline(elapsed, Timestamp::from_second(5_400).unwrap(), boundary), Duration::from_mins(90));
    alarm.invalidate();
    assert_eq!(alarm.deadline(elapsed, Timestamp::from_second(1_800).unwrap(), boundary), Duration::from_mins(150));
}
