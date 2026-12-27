use std::collections::HashMap;

use crate::i18n;
use crate::platform::system;
use crate::playlist::{Change, EntryId, Playlist, WEEK_DAYS};

pub(super) fn captions(playlist: &Playlist) -> HashMap<EntryId, String> {
    return match playlist.change {
        Change::TimeOfDay => playlist
            .slots()
            .into_iter()
            .map(|(id, from, to)| (id, range(&i18n::clock(from), &i18n::clock(to))))
            .collect(),
        Change::DayOfWeek => days(playlist),
        Change::Timer | Change::Manual => HashMap::new(),
    };
}

fn range(from: &str, to: &str) -> String {
    return format!("{from} – {to}");
}

fn days(playlist: &Playlist) -> HashMap<EntryId, String> {
    let names = i18n::weekdays();
    let first = usize::from(system::first_weekday()).saturating_sub(1);
    let name = |day: usize| {
        return names
            .get((first + day) % WEEK_DAYS)
            .cloned()
            .unwrap_or_default();
    };
    let mut start = 0;
    return playlist
        .days()
        .into_iter()
        .map(|(id, share)| {
            let from = start;
            start += usize::from(share);
            let text = if share == 1 {
                name(from)
            } else {
                range(&name(from), &name(start - 1))
            };
            return (id, text);
        })
        .collect();
}
