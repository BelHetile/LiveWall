use std::collections::HashSet;

use jiff::{SignedDuration, Timestamp, Zoned};
use proto::{ApplyTarget, ErrorCode, Response};
use serde::Serialize;
use serde_json::Value;

use crate::i18n;
use crate::menu::MenuPlaylist;
use crate::model::{ItemId, ItemKind, merge_patch};
use crate::platform::hotkeys::Owner;
use crate::platform::{cancel_timer, schedule_timer, system};
use crate::playlist::{
    Change, Clock, EntryId, Playlist, PlaylistId, Run, Step, TooMany, WEEK_DAYS,
};
use crate::random;
use crate::store;

use super::privacy;
use super::route::ok;
use super::{App, EMPTY_NAME, Event, NO_SUCH_ITEM};

pub(super) const NO_SUCH_PLAYLIST: &str = i18n::key("no such playlist");
const NO_SUCH_ENTRY: &str = i18n::key("no such playlist entry");
const TOO_FEW: &str = i18n::key("a playlist needs at least two wallpapers");
const SCHEDULED: &str = i18n::key("this playlist follows a schedule");
const TOO_MANY: &str = i18n::key("a day-of-week playlist holds up to 7 wallpapers");
const FIXED: &str = i18n::key("id, entries, last and hotkey cannot be set here");

pub(super) fn local_now() -> (Zoned, u8) {
    return (
        Timestamp::now().to_zoned(system::time_zone()),
        system::first_weekday(),
    );
}

fn interval(playlist: &Playlist) -> SignedDuration {
    return SignedDuration::from_secs(i64::from(playlist.minutes) * 60);
}

fn later(now: Timestamp, playlist: &Playlist) -> Clock {
    return Clock::Due {
        at: now.checked_add(interval(playlist)).unwrap_or(now),
    };
}

fn earliest(current: Option<Timestamp>, candidate: Option<Timestamp>) -> Option<Timestamp> {
    return match (current, candidate) {
        (Some(current), Some(candidate)) => Some(current.min(candidate)),
        (current, candidate) => current.or(candidate),
    };
}

fn space_of(target: &ApplyTarget) -> Option<&str> {
    return match target {
        ApplyTarget::Default => None,
        ApplyTarget::Space { space } => Some(space),
    };
}

fn known_entries(playlist: &Playlist, entries: &[EntryId]) -> Result<(), Response> {
    if entries.iter().all(|entry| playlist.entry(*entry).is_some()) {
        return Ok(());
    }
    return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ENTRY));
}

#[derive(Serialize)]
pub struct PlaylistView {
    #[serde(flatten)]
    pub playlist: Playlist,
    pub playing: Vec<ApplyTarget>,
}

fn too_many(_: TooMany) -> Response {
    return Response::err(ErrorCode::Invalid, TOO_MANY);
}

impl App {
    fn showable(&self) -> HashSet<ItemId> {
        return self
            .library
            .items
            .iter()
            .filter(|item| item.playable && (self.unlocked || !self.library.is_private(item)))
            .map(|item| item.id)
            .collect();
    }

    fn run_targets(&self) -> Vec<ApplyTarget> {
        let mut targets: Vec<ApplyTarget> = self
            .library
            .placement
            .run
            .iter()
            .map(|_| ApplyTarget::Default)
            .collect();
        targets.extend(
            self.library
                .placement
                .runs
                .keys()
                .map(|space| ApplyTarget::Space {
                    space: space.clone(),
                }),
        );
        return targets;
    }

    fn run(&self, target: &ApplyTarget) -> Option<&Run> {
        return match target {
            ApplyTarget::Default => self.library.placement.run.as_ref(),
            ApplyTarget::Space { space } => self.library.placement.runs.get(space),
        };
    }

    fn put_run(&mut self, target: &ApplyTarget, run: Option<Run>) {
        match (target, run) {
            (ApplyTarget::Default, run) => self.library.placement.run = run,
            (ApplyTarget::Space { space }, Some(run)) => {
                self.library.placement.runs.insert(space.clone(), run);
            }
            (ApplyTarget::Space { space }, None) => {
                self.library.placement.runs.remove(space);
            }
        }
    }

    pub(super) fn end_run(&mut self, target: &ApplyTarget) {
        self.put_run(target, None);
    }

    fn paused_now(&self) -> bool {
        return self.paused || !self.verdict.action.keeps_running();
    }

    fn holds(&self, target: &ApplyTarget) -> bool {
        return privacy::holds_private(
            &self.library,
            space_of(target),
            self.unlocked,
            &self.settings.privacy,
        );
    }

    fn is_video(&self, item: Option<ItemId>) -> bool {
        return item
            .and_then(|id| self.library.item(id))
            .is_some_and(|entry| entry.kind == ItemKind::Video);
    }

    fn present(&mut self, target: &ApplyTarget, playlist: PlaylistId, entry: EntryId) -> bool {
        let Some(item) = self
            .library
            .playlist(playlist)
            .and_then(|list| list.item_of(entry))
        else {
            return false;
        };
        self.apply_target(Some(item), target);
        if let Some(list) = self.library.playlist_mut(playlist) {
            list.last = Some(entry);
        }
        return true;
    }

    fn reapply_for(&mut self, playlist: PlaylistId, transition: Option<&proto::Transition>) {
        let own = self
            .library
            .playlist(playlist)
            .and_then(|list| list.transition.clone());
        let chosen = transition.cloned().or(own);
        self.reapply_with(chosen.as_ref());
    }

    fn save_library(&self) {
        if let Err(error) = store::save(&self.paths.library_file(), &self.library) {
            tracing::warn!(%error, "cannot save library");
        }
    }

    pub(super) fn sync_playlists(&mut self) {
        let now = Timestamp::now();
        let (zoned, first_weekday) = local_now();
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        let paused = self.paused_now();
        let before = (
            self.library.placement.run.clone(),
            self.library.placement.runs.clone(),
        );
        let mut changed: Option<PlaylistId> = None;
        let mut wake: Option<Timestamp> = None;
        for target in self.run_targets() {
            let Some(mut run) = self.run(&target).cloned() else {
                continue;
            };
            let Some(playlist) = self.library.playlist(run.playlist).cloned() else {
                self.put_run(&target, None);
                continue;
            };
            if playlist.playable(&show) < 2 || self.holds(&target) {
                run.clock = run.clock.freeze(now);
                wake = earliest(wake, playlist.next_change(&zoned));
                self.put_run(&target, Some(run));
                continue;
            }
            match playlist.change {
                Change::TimeOfDay | Change::DayOfWeek => {
                    if let Some(want) = playlist.scheduled(&zoned, first_weekday, &show)
                        && want != run.entry
                        && self.present(&target, playlist.id, want)
                    {
                        run.entry = want;
                        changed.get_or_insert(playlist.id);
                    }
                    run.clock = Clock::Idle;
                }
                Change::Manual => run.clock = Clock::Idle,
                Change::Timer => {
                    if paused && !playlist.while_paused {
                        run.clock = run.clock.freeze(now);
                    } else if playlist.on_video_end && self.is_video(playlist.item_of(run.entry)) {
                        run.clock = Clock::Idle;
                    } else {
                        run.clock = match run.clock.thaw(now) {
                            Clock::Idle => later(now, &playlist),
                            other => other,
                        };
                        if let Clock::Due { at } = run.clock
                            && at <= now
                        {
                            if playlist.step(&mut run, Step::Next, &show, &mut random::below)
                                && self.present(&target, playlist.id, run.entry)
                            {
                                changed.get_or_insert(playlist.id);
                            }
                            run.clock = later(now, &playlist);
                        }
                    }
                }
            }
            if let Clock::Due { at } = run.clock {
                wake = earliest(wake, Some(at));
            }
            wake = earliest(wake, playlist.next_change(&zoned));
            self.put_run(&target, Some(run));
        }
        if let Some(playlist) = changed {
            self.persist_library();
            self.reapply_for(playlist, None);
        } else if (&self.library.placement.run, &self.library.placement.runs)
            != (&before.0, &before.1)
        {
            self.save_library();
        }
        cancel_timer(self.playlist_timer.take());
        if let Some(at) = wake {
            let seconds = at.duration_since(now).as_secs_f64();
            let timer = schedule_timer(seconds.max(0.1), false, || Event::PlaylistTick);
            timer.setTolerance(1.0);
            self.playlist_timer = Some(timer);
        }
    }

    pub(super) fn video_ended(&mut self, item: ItemId) {
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        let paused = self.paused_now();
        let mut changed: Option<PlaylistId> = None;
        for target in self.run_targets() {
            let Some(mut run) = self.run(&target).cloned() else {
                continue;
            };
            let Some(playlist) = self.library.playlist(run.playlist).cloned() else {
                continue;
            };
            if playlist.change != Change::Timer
                || !playlist.on_video_end
                || playlist.item_of(run.entry) != Some(item)
            {
                continue;
            }
            if playlist.playable(&show) < 2
                || self.holds(&target)
                || (paused && !playlist.while_paused)
            {
                continue;
            }
            if playlist.step(&mut run, Step::Next, &show, &mut random::below)
                && self.present(&target, playlist.id, run.entry)
            {
                changed.get_or_insert(playlist.id);
            }
            run.clock = Clock::Idle;
            self.put_run(&target, Some(run));
        }
        if let Some(playlist) = changed {
            self.persist_library();
            self.reapply_for(playlist, None);
        }
        self.sync_playlists();
    }

    pub(super) fn launch_playlists(&mut self) {
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        let mut changed: Option<PlaylistId> = None;
        for target in self.run_targets() {
            let Some(mut run) = self.run(&target).cloned() else {
                continue;
            };
            let Some(playlist) = self.library.playlist(run.playlist).cloned() else {
                continue;
            };
            if playlist.change != Change::Timer || !playlist.begin_first {
                continue;
            }
            let Some(first) = playlist.start(&show, &mut random::below) else {
                continue;
            };
            if first != run.entry && self.present(&target, playlist.id, first) {
                changed.get_or_insert(playlist.id);
            }
            run.entry = first;
            run.clock = Clock::Idle;
            run.round.clear();
            self.put_run(&target, Some(run));
        }
        if let Some(playlist) = changed {
            self.persist_library();
            self.reapply_for(playlist, None);
        }
        self.sync_playlists();
    }

    pub fn play_playlist(
        &mut self,
        id: PlaylistId,
        target: &ApplyTarget,
        transition: Option<&proto::Transition>,
    ) -> Response {
        let Some(playlist) = self.library.playlist(id).cloned() else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        };
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        if playlist.playable(&show) < 2 {
            return Response::err(ErrorCode::Invalid, TOO_FEW);
        }
        let entry = if playlist.follows_schedule() {
            let (zoned, first_weekday) = local_now();
            playlist.scheduled(&zoned, first_weekday, &show)
        } else {
            playlist.start(&show, &mut random::below)
        };
        let Some(entry) = entry else {
            return Response::err(ErrorCode::Invalid, TOO_FEW);
        };
        if *target == ApplyTarget::Default {
            self.library.placement.runs.clear();
            for assignment in self.library.placement.spaces.values_mut() {
                assignment.item = None;
            }
        }
        self.present(target, id, entry);
        self.put_run(
            target,
            Some(Run {
                playlist: id,
                entry,
                round: Vec::new(),
                clock: Clock::Idle,
            }),
        );
        self.sync_playlists();
        self.persist_library();
        self.reapply_for(id, transition);
        return ok(&serde_json::json!({
            "playlist": id.to_string(),
            "entry": entry.to_string(),
            "item": playlist.item_of(entry).map(|item| item.to_string()),
        }));
    }

    pub fn stop_playlist(&mut self, target: &ApplyTarget) -> Response {
        let stopped = self.run(target).is_some();
        self.end_run(target);
        self.sync_playlists();
        self.persist_library();
        return ok(&serde_json::json!({ "stopped": stopped }));
    }

    pub fn run_target(&self, space: Option<&str>) -> Option<ApplyTarget> {
        return self.library.placement.run_target(space);
    }

    pub(super) fn steppable(&self) -> Option<bool> {
        let space = self.current_space();
        let target = self.run_target(space.as_deref())?;
        let run = self.run(&target)?;
        return Some(
            !self
                .library
                .playlist(run.playlist)
                .is_some_and(Playlist::follows_schedule),
        );
    }

    pub(super) fn menu_playlists(&self) -> Vec<MenuPlaylist> {
        let space = self.current_space();
        let playing = self
            .run_target(space.as_deref())
            .and_then(|target| self.run(&target))
            .map(|run| run.playlist);
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        return self
            .library
            .playlists
            .iter()
            .map(|playlist| MenuPlaylist {
                id: playlist.id,
                name: playlist.name.clone(),
                playing: playing == Some(playlist.id),
                playable: playlist.playable(&show) > 1,
            })
            .collect();
    }

    pub(super) fn stop_here(&mut self) {
        let space = self.current_space();
        if let Some(target) = self.run_target(space.as_deref()) {
            let _ = self.stop_playlist(&target);
        }
    }

    pub fn step_run(
        &mut self,
        target: &ApplyTarget,
        step: Step,
        transition: Option<&proto::Transition>,
    ) -> Response {
        let Some(mut run) = self.run(target).cloned() else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        };
        let Some(playlist) = self.library.playlist(run.playlist).cloned() else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        };
        if playlist.follows_schedule() {
            return Response::err(ErrorCode::Invalid, SCHEDULED);
        }
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        let changed = playlist.step(&mut run, step, &show, &mut random::below)
            && self.present(target, playlist.id, run.entry);
        run.clock = Clock::Idle;
        let entry = run.entry;
        self.put_run(target, Some(run));
        if changed {
            self.persist_library();
            self.reapply_for(playlist.id, transition);
        }
        self.sync_playlists();
        return ok(&serde_json::json!({
            "item": playlist.item_of(entry).map(|item| item.to_string()),
            "entry": entry.to_string(),
        }));
    }

    pub(super) fn step_playlist(
        &mut self,
        step: Step,
        transition: Option<&proto::Transition>,
    ) -> Option<Response> {
        let space = self.current_space();
        let target = self.run_target(space.as_deref())?;
        return Some(self.step_run(&target, step, transition));
    }

    pub fn playlist_view(&self, playlist: &Playlist) -> PlaylistView {
        let mut shown = playlist.clone();
        if !self.unlocked {
            shown
                .entries
                .retain(|entry| !self.library.is_private_id(entry.item));
            if shown.last.is_some_and(|last| shown.entry(last).is_none()) {
                shown.last = None;
            }
        }
        let playing = self
            .run_targets()
            .into_iter()
            .filter(|target| {
                self.run(target)
                    .is_some_and(|run| run.playlist == playlist.id)
            })
            .collect();
        return PlaylistView {
            playlist: shown,
            playing,
        };
    }

    pub fn playlists_view(&self) -> Vec<PlaylistView> {
        return self
            .library
            .playlists
            .iter()
            .map(|playlist| self.playlist_view(playlist))
            .collect();
    }

    fn repair_runs(&mut self, before: &Playlist, after: &Playlist) {
        let showable = self.showable();
        let show = |item: ItemId| showable.contains(&item);
        let timing = before.change != after.change
            || before.minutes != after.minutes
            || before.shuffle != after.shuffle
            || before.on_video_end != after.on_video_end
            || before.begin_first != after.begin_first
            || before.intro != after.intro;
        let mut changed = false;
        for target in self.run_targets() {
            let Some(mut run) = self.run(&target).cloned() else {
                continue;
            };
            if run.playlist != after.id {
                continue;
            }
            if timing {
                run.clock = Clock::Idle;
            }
            if before.shuffle != after.shuffle {
                run.round.clear();
            }
            let entry = run.entry;
            run.repair(before, after, &show, &mut random::below);
            if run.entry != entry && self.present(&target, after.id, run.entry) {
                changed = true;
            }
            self.put_run(&target, Some(run));
        }
        if changed {
            self.reapply_for(after.id, None);
        }
    }

    fn edit_playlist(
        &mut self,
        id: PlaylistId,
        edit: impl FnOnce(&mut Playlist) -> Result<(), Response>,
    ) -> Response {
        let Some(before) = self.library.playlist(id).cloned() else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        };
        let mut after = before.clone();
        if let Err(response) = edit(&mut after) {
            return response;
        }
        if let Some(slot) = self.library.playlist_mut(id) {
            *slot = after.clone();
        }
        self.repair_runs(&before, &after);
        self.sync_playlists();
        self.persist_library();
        return match self.library.playlist(id) {
            Some(playlist) => ok(&self.playlist_view(playlist)),
            None => Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST),
        };
    }

    pub fn create_playlist(&mut self, name: String, items: &[ItemId]) -> PlaylistId {
        let mut playlist = Playlist::new(name);
        let known: Vec<ItemId> = items
            .iter()
            .copied()
            .filter(|item| self.library.item(*item).is_some())
            .collect();
        if playlist.insert(&known, None).is_err() {
            tracing::warn!("cannot add wallpapers to a new playlist");
        }
        let id = playlist.id;
        self.library.playlists.push(playlist);
        self.persist_library();
        return id;
    }

    pub fn rename_playlist(&mut self, id: PlaylistId, name: String) -> Response {
        if name.trim().is_empty() {
            return Response::err(ErrorCode::Invalid, EMPTY_NAME);
        }
        return self.edit_playlist(id, |playlist| {
            playlist.name = name;
            return Ok(());
        });
    }

    pub fn delete_playlist(&mut self, id: PlaylistId) -> Response {
        if self.library.playlist(id).is_none() {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        }
        self.hotkeys.unregister_owner(Owner::Playlist(id));
        self.hotkey_owner_failures.remove(&Owner::Playlist(id));
        self.library.playlists.retain(|playlist| playlist.id != id);
        if self
            .library
            .placement
            .run
            .as_ref()
            .is_some_and(|run| run.playlist == id)
        {
            self.library.placement.run = None;
        }
        self.library
            .placement
            .runs
            .retain(|_, run| run.playlist != id);
        self.sync_playlists();
        self.persist_library();
        return ok(&serde_json::json!({ "deleted": true }));
    }

    pub fn add_to_playlist(
        &mut self,
        id: PlaylistId,
        items: &[ItemId],
        at: Option<usize>,
    ) -> Response {
        if items.iter().any(|item| self.library.item(*item).is_none()) {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        }
        return self.edit_playlist(id, |playlist| {
            return playlist.insert(items, at).map(|_| ()).map_err(too_many);
        });
    }

    pub fn remove_from_playlist(&mut self, id: PlaylistId, entries: &[EntryId]) -> Response {
        return self.edit_playlist(id, |playlist| {
            known_entries(playlist, entries)?;
            playlist.remove(entries);
            return Ok(());
        });
    }

    pub fn reorder_playlist(&mut self, id: PlaylistId, entries: &[EntryId], to: usize) -> Response {
        return self.edit_playlist(id, |playlist| {
            known_entries(playlist, entries)?;
            playlist.reorder(entries, to);
            return Ok(());
        });
    }

    pub fn set_playlist(&mut self, id: PlaylistId, patch: &Value) -> Response {
        return self.edit_playlist(id, |playlist| {
            let mut value = serde_json::to_value(&*playlist)
                .map_err(|error| Response::err(ErrorCode::Invalid, error.to_string()))?;
            merge_patch(&mut value, patch);
            let mut merged: Playlist = serde_json::from_value(value)
                .map_err(|error| Response::err(ErrorCode::Invalid, error.to_string()))?;
            if merged.id != playlist.id
                || merged.entries != playlist.entries
                || merged.last != playlist.last
                || merged.hotkey != playlist.hotkey
            {
                return Err(Response::err(ErrorCode::Invalid, FIXED));
            }
            if merged.name.trim().is_empty() {
                return Err(Response::err(ErrorCode::Invalid, EMPTY_NAME));
            }
            if merged.change == Change::DayOfWeek && merged.entries.len() > WEEK_DAYS {
                return Err(too_many(TooMany));
            }
            if let Some(transition) = &mut merged.transition {
                transition.normalize();
            }
            merged.normalize();
            *playlist = merged;
            return Ok(());
        });
    }

    pub fn set_slot_end(&mut self, id: PlaylistId, entry: EntryId, ends: Option<u16>) -> Response {
        return self.edit_playlist(id, |playlist| {
            let Some(slot) = playlist.entries.iter_mut().find(|slot| slot.id == entry) else {
                return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ENTRY));
            };
            slot.ends = ends;
            playlist.normalize();
            return Ok(());
        });
    }

    pub(super) fn drop_playlist_items(&mut self, items: &[ItemId]) {
        let touched: Vec<PlaylistId> = self
            .library
            .playlists
            .iter()
            .filter(|playlist| {
                playlist
                    .entries
                    .iter()
                    .any(|entry| items.contains(&entry.item))
            })
            .map(|playlist| playlist.id)
            .collect();
        for id in touched {
            let Some(before) = self.library.playlist(id).cloned() else {
                continue;
            };
            let gone: Vec<EntryId> = before
                .entries
                .iter()
                .filter(|entry| items.contains(&entry.item))
                .map(|entry| entry.id)
                .collect();
            let mut after = before.clone();
            after.remove(&gone);
            if let Some(slot) = self.library.playlist_mut(id) {
                *slot = after.clone();
            }
            self.repair_runs(&before, &after);
        }
    }
}
