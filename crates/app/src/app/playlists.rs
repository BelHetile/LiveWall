//! Playlist assignment and independent rotation deadlines. One main-thread timer serves all targets.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_foundation::NSTimer;
use proto::{ApplyTarget, ErrorCode, Response, Transition};
use serde::Serialize;
use uuid::Uuid;

use super::{App, Event, LOCKED, Selection, ok, parse_item, privacy};
use crate::model::{Assignment, ItemId, Library, Playlist, PlaylistEdit, PlaylistError, PlaylistId};
use crate::platform::{cancel_timer, schedule_timer, spaces};
use crate::playlist::{self, Direction, ShuffleCycle};
use crate::{random, rules};

const NO_PLAYABLE: &str = "No playable wallpapers are available.";
const NO_SUCH_PLAYLIST: &str = "No such playlist.";
const CHANGED_PLAYLIST: &str = "The playlist changed. Try again.";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Default,
    Space(String),
}

impl Target {
    fn from_apply(target: &ApplyTarget) -> Self {
        match target {
            ApplyTarget::Default => Self::Default,
            ApplyTarget::Space { space } => Self::Space(space.clone()),
        }
    }

    fn apply(&self) -> ApplyTarget {
        match self {
            Self::Default => ApplyTarget::Default,
            Self::Space(space) => ApplyTarget::Space { space: space.clone() },
        }
    }

    fn space(&self) -> Option<&str> {
        match self {
            Self::Default => None,
            Self::Space(space) => Some(space),
        }
    }

    fn assignment<'a>(&self, library: &'a Library) -> Option<&'a Assignment> {
        match self {
            Self::Default => Some(&library.placement.default),
            Self::Space(space) => library.placement.spaces.get(space),
        }
    }

    fn assignment_mut<'a>(&self, library: &'a mut Library) -> &'a mut Assignment {
        match self {
            Self::Default => &mut library.placement.default,
            Self::Space(space) => library.placement.spaces.entry(space.clone()).or_default(),
        }
    }
}

fn assigned_targets(library: &Library) -> impl Iterator<Item = (Target, &Assignment)> {
    std::iter::once((Target::Default, &library.placement.default))
        .chain(library.placement.spaces.iter().map(|(space, assignment)| (Target::Space(space.clone()), assignment)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Legacy,
    Playlist(PlaylistId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    source: Source,
    interval: Duration,
    shuffle: bool,
}

impl Plan {
    fn new(source: Source, minutes: u32, shuffle: bool) -> Self {
        Self { source, interval: Duration::from_secs(u64::from(minutes.clamp(1, 1440)) * 60), shuffle }
    }
}

struct Slot {
    plan: Plan,
    deadline: Instant,
    cycle: ShuffleCycle,
}

impl Slot {
    fn new(plan: Plan, now: Instant) -> Self {
        Self { plan, deadline: now + plan.interval, cycle: ShuffleCycle::default() }
    }
}

struct Armed {
    token: Uuid,
    deadline: Instant,
    timer: Option<Retained<NSTimer>>,
}

#[derive(Default)]
pub(super) struct Rotation {
    slots: BTreeMap<Target, Slot>,
    armed: Option<Armed>,
}

impl Rotation {
    fn reconcile(&mut self, plans: BTreeMap<Target, Plan>, reset: &[Target], now: Instant) {
        self.slots.retain(|target, _| plans.contains_key(target));
        for (target, plan) in plans {
            if self.slots.get(&target).is_none_or(|slot| slot.plan != plan) || reset.contains(&target) {
                self.slots.insert(target, Slot::new(plan, now));
            }
        }
    }

    fn earliest(&self) -> Option<Instant> {
        self.slots.values().map(|slot| slot.deadline).min()
    }

    fn cancel(&mut self) {
        cancel_timer(self.armed.take().and_then(|armed| armed.timer));
    }

    pub(super) fn stop(&mut self) {
        self.cancel();
        self.slots.clear();
    }

    fn arm(&mut self, now: Instant) {
        let deadline = self.earliest();
        if self.armed.as_ref().map(|armed| armed.deadline) == deadline {
            return;
        }
        self.cancel();
        if let Some(deadline) = deadline {
            let token = Uuid::new_v4();
            let seconds = deadline.saturating_duration_since(now).as_secs_f64().max(0.001);
            let timer = schedule_timer(seconds, false, move || Event::RotateTick { generation: token });
            self.armed = Some(Armed { token, deadline, timer: Some(timer) });
        }
    }

    fn due(&mut self, token: Uuid, now: Instant) -> Option<Vec<Target>> {
        // A callback already queued before cancellation cannot consume a new timer.
        if self.armed.as_ref().is_none_or(|armed| armed.token != token) {
            return None;
        }
        self.cancel();
        let mut due = Vec::new();
        for (target, slot) in &mut self.slots {
            if slot.deadline <= now {
                due.push(target.clone());
                // No catch-up storm after sleep or an overdue main-loop callback.
                slot.deadline = now + slot.plan.interval;
            }
        }
        Some(due)
    }
}

fn rotation_plans(
    library: &Library,
    unlocked: bool,
    settings: &crate::model::Settings,
    known: &[String],
) -> BTreeMap<Target, Plan> {
    let mut plans = BTreeMap::new();
    let known: BTreeSet<&str> = known.iter().map(String::as_str).filter(|space| *space != spaces::ALL_SPACES).collect();
    let mut eligible = BTreeMap::new();
    for (target, assignment) in assigned_targets(library) {
        if target.space().is_some_and(|space| !known.contains(space)) {
            continue;
        }
        if let Some(id) = assignment.playlist {
            if let Some(list) = library.playlist(id)
                && list.auto_rotate
                && *eligible.entry(id).or_insert_with(|| {
                    if !unlocked && library.playlist_private(id) {
                        0
                    } else {
                        library.playlist_eligible(id, unlocked).len()
                    }
                }) >= 2
            {
                plans.insert(target, Plan::new(Source::Playlist(id), list.interval_minutes, list.shuffle));
            }
            // A bound playlist never falls through to whole-library rotation, even while empty or disabled.
        } else if target == Target::Default
            && settings.auto_rotate
            && library
                .items
                .iter()
                .filter(|item| item.playable && (unlocked || !library.is_private(item)))
                .take(2)
                .count()
                >= 2
        {
            plans.insert(target, Plan::new(Source::Legacy, settings.rotate_minutes, settings.shuffle));
        }
    }
    plans
}

fn repair_assignments(library: &mut Library, unlocked: bool) -> bool {
    // Keep a valid raw current member even if locked. The existing privacy resolver provides a safe substitute.
    let mut changed = Vec::new();
    let playable: HashSet<ItemId> = library.items.iter().filter(|item| item.playable).map(|item| item.id).collect();
    let mut first = BTreeMap::new();
    for (target, assignment) in assigned_targets(library) {
        let Some(id) = assignment.playlist else { continue };
        let Some(list) = library.playlist(id) else { continue };
        let current = assignment.item.filter(|item| list.items.contains(item) && playable.contains(item));
        let next = current.or_else(|| {
            *first.entry(id).or_insert_with(|| {
                if !unlocked && library.playlist_private(id) {
                    None
                } else {
                    library.playlist_eligible(id, unlocked).first().copied()
                }
            })
        });
        if assignment.item != next {
            changed.push((target, next));
        }
    }
    let repaired = !changed.is_empty();
    for (target, item) in changed {
        target.assignment_mut(library).item = item;
        library.remember(target.space(), item);
    }
    repaired
}

fn sealed_playlist(library: &Library, unlocked: bool, target: &Target) -> bool {
    !unlocked
        && target
            .assignment(library)
            .and_then(|assignment| assignment.playlist)
            .is_some_and(|id| library.playlist_private(id))
}

fn parse_playlist(id: &str) -> Result<PlaylistId, Response> {
    id.parse().map_err(|_| Response::err(ErrorCode::Invalid, "Invalid playlist ID."))
}

fn parse_members(ids: &[String]) -> Result<Vec<ItemId>, Response> {
    ids.iter().map(|id| parse_item(id)).collect()
}

fn model_error(error: PlaylistError) -> Response {
    match error {
        PlaylistError::NotFound => Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST),
        PlaylistError::Invalid(reason) => Response::err(ErrorCode::Invalid, reason),
        PlaylistError::Conflict => Response::err(ErrorCode::Invalid, CHANGED_PLAYLIST),
    }
}

pub fn visible_playlists(library: &Library, unlocked: bool) -> Vec<&Playlist> {
    if unlocked {
        return library.playlists.iter().collect();
    }
    // One library pass even with hundreds of lists, not one whole-library scan per list.
    let locked: HashSet<_> = library.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
    let private: HashSet<_> = library
        .items
        .iter()
        .filter(|item| item.folder.is_some_and(|id| locked.contains(&id)))
        .map(|item| item.id)
        .collect();
    library.playlists.iter().filter(|list| !list.items.iter().any(|id| private.contains(id))).collect()
}

#[derive(Serialize)]
struct Binding {
    playlist: PlaylistId,
    target: ApplyTarget,
}

#[derive(Serialize)]
struct Report<'a> {
    playlists: Vec<&'a Playlist>,
    assignments: Vec<Binding>,
}

fn report(library: &Library, unlocked: bool) -> Report<'_> {
    let playlists = visible_playlists(library, unlocked);
    let visible: BTreeSet<PlaylistId> = playlists.iter().map(|list| list.id).collect();
    let assignments = assigned_targets(library)
        .filter_map(|(target, assignment)| {
            let playlist = assignment.playlist.filter(|id| visible.contains(id))?;
            Some(Binding { playlist, target: target.apply() })
        })
        .collect();
    Report { playlists, assignments }
}

impl App {
    pub(super) fn repair_playlist_assignments(&mut self) -> bool {
        repair_assignments(&mut self.library, self.unlocked)
    }

    fn rotation_plans(&self) -> BTreeMap<Target, Plan> {
        rotation_plans(&self.library, self.unlocked, &self.settings, &self.desktops().0)
    }

    fn sync_rotations(&mut self, reset: &[Target]) {
        if self.stopped {
            return;
        }
        let plans = self.rotation_plans();
        let now = Instant::now();
        self.rotation.reconcile(plans, reset, now);
        self.rotation.arm(now);
    }

    pub(super) fn restart_rotation(&mut self) {
        self.sync_rotations(&[]);
    }

    pub(super) fn restart_rotation_for(&mut self, target: &ApplyTarget) {
        self.sync_rotations(&[Target::from_apply(target)]);
    }

    pub fn next_change(&self) -> Option<f64> {
        if self.paused || !self.verdict.action.keeps_running() {
            return None;
        }
        let target = Target::from_apply(&self.current_target());
        if sealed_playlist(&self.library, self.unlocked, &target) {
            return None;
        }
        let slot = self.rotation.slots.get(&target)?;
        Some(slot.deadline.saturating_duration_since(Instant::now()).as_secs_f64())
    }

    fn rotation_ids(&self, target: &Target) -> Vec<ItemId> {
        if let Some(id) = target.assignment(&self.library).and_then(|assignment| assignment.playlist) {
            return self.library.playlist_eligible(id, self.unlocked);
        }
        self.selectable_ids()
    }

    fn holds_private_target(&self, target: &Target) -> bool {
        if *target == Target::Default {
            return privacy::holds_private(&self.library, self.unlocked, &self.settings.privacy);
        }
        !self.unlocked
            && self.reveals_desktop()
            && self.library.resolve(target.space(), true).is_some_and(|id| self.library.is_private_id(id))
    }

    pub(super) fn rotate_tick(&mut self, generation: Uuid) {
        let now = Instant::now();
        let Some(due) = self.rotation.due(generation, now) else { return };
        if self.stopped {
            return;
        }
        let plans = self.rotation_plans();
        let mut changed = false;
        for target in due {
            let Some(plan) = plans.get(&target).copied() else { continue };
            if self.rotation.slots.get(&target).is_none_or(|slot| slot.plan != plan)
                || self.holds_private_target(&target)
            {
                continue;
            }
            let ids = self.rotation_ids(&target);
            if !rules::should_rotate(true, self.paused, &self.verdict, ids.len()) {
                continue;
            }
            let current = self.library.resolve(target.space(), self.unlocked);
            let next = if plan.shuffle {
                match plan.source {
                    Source::Legacy => {
                        let at = current.and_then(|id| ids.iter().position(|item| *item == id));
                        ids.get(random::index_but(ids.len(), at)).copied()
                    }
                    Source::Playlist(_) => self
                        .rotation
                        .slots
                        .get_mut(&target)
                        .and_then(|slot| slot.cycle.choose(&ids, current, random::index)),
                }
            } else {
                playlist::ordered(&ids, current, Direction::Next)
            };
            if let Some(item) = next.filter(|item| Some(*item) != current) {
                self.set_rotation_cursor(Some(item), &target.apply(), false);
                changed = true;
            }
        }
        // Multiple due targets publish one consistent state and share one render refresh.
        if changed {
            self.persist_library();
            self.reapply();
        }
        self.rotation.reconcile(plans, &[], now);
        self.rotation.arm(Instant::now());
    }

    pub(super) fn set_rotation_cursor(&mut self, item: Option<ItemId>, target: &ApplyTarget, clear_playlist: bool) {
        let target = Target::from_apply(target);
        let assignment = target.assignment_mut(&mut self.library);
        assignment.item = item;
        if clear_playlist {
            assignment.playlist = None;
        }
        self.library.remember(target.space(), item);
    }

    pub(super) fn select_on_playlist_or_library(
        &mut self,
        target: &ApplyTarget,
        selection: Selection,
        transition: Option<&Transition>,
    ) -> Response {
        let key = Target::from_apply(target);
        // Never expose the order or public subset of a hidden mixed playlist via manual stepping.
        if sealed_playlist(&self.library, self.unlocked, &key) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let ids = self.rotation_ids(&key);
        let current = self.library.resolve(key.space(), self.unlocked);
        let next = match selection {
            Selection::Next => playlist::ordered(&ids, current, Direction::Next),
            Selection::Previous => playlist::ordered(&ids, current, Direction::Previous),
            Selection::Random => playlist::random(&ids, current, random::index),
        };
        let Some(item) = next else {
            let reason = if key.assignment(&self.library).is_some_and(|assignment| assignment.playlist.is_some()) {
                NO_PLAYABLE
            } else {
                "library is empty"
            };
            return Response::err(ErrorCode::NotFound, reason);
        };
        self.set_rotation_cursor(Some(item), target, false);
        self.persist_library();
        self.reapply_with(transition);
        self.restart_rotation_for(target);
        ok(&serde_json::json!({"item":item.to_string()}))
    }

    pub(super) fn playlist_list(&self) -> Response {
        ok(&report(&self.library, self.unlocked))
    }

    pub(super) fn playlist_create(
        &mut self,
        name: String,
        items: &[String],
        interval_minutes: u32,
        shuffle: bool,
        auto_rotate: bool,
    ) -> Result<Response, Response> {
        let edit = PlaylistEdit {
            name: Some(name),
            items: Some(parse_members(items)?),
            interval_minutes: Some(interval_minutes),
            shuffle: Some(shuffle),
            auto_rotate: Some(auto_rotate),
        };
        let id = self.library.create_playlist(edit).map_err(model_error)?;
        self.persist_library();
        Ok(ok(&self.library.playlist(id)))
    }

    pub(super) fn playlist_edit(
        &mut self,
        id: &str,
        expected_revision: Option<u64>,
        edit: PlaylistEdit,
    ) -> Result<Response, Response> {
        let id = parse_playlist(id)?;
        let revision = self.library.playlist(id).map(|list| list.revision);
        let reset: Vec<_> = assigned_targets(&self.library)
            .filter(|(_, assignment)| assignment.playlist == Some(id))
            .map(|(target, _)| target)
            .collect();
        self.library.edit_playlist(id, expected_revision, edit).map_err(model_error)?;
        if self.library.playlist(id).map(|list| list.revision) == revision {
            return Ok(ok(&self.library.playlist(id)));
        }
        self.repair_playlist_assignments();
        self.persist_library();
        if !reset.is_empty() {
            self.reapply();
        }
        self.sync_rotations(&reset);
        Ok(ok(&self.library.playlist(id)))
    }

    pub(super) fn playlist_delete(&mut self, id: &str, expected_revision: Option<u64>) -> Result<Response, Response> {
        let id = parse_playlist(id)?;
        let bound = assigned_targets(&self.library).any(|(_, assignment)| assignment.playlist == Some(id));
        self.library.delete_playlist(id, expected_revision).map_err(model_error)?;
        self.persist_library();
        if bound {
            self.reapply();
            self.restart_rotation();
        }
        Ok(ok(&serde_json::json!({"deleted":true})))
    }

    pub(super) fn playlist_assign(
        &mut self,
        playlist: Option<&str>,
        target: &ApplyTarget,
        everywhere: bool,
    ) -> Result<Response, Response> {
        let key = Target::from_apply(target);
        if everywhere && key != Target::Default {
            return Err(Response::err(ErrorCode::Invalid, "All-desktop assignment requires the default target."));
        }
        if let Some(space) = key.space()
            && (space == spaces::ALL_SPACES || !self.desktops().0.iter().any(|known| known == space))
        {
            return Err(Response::err(ErrorCode::NotFound, "No such desktop Space."));
        }
        let id = playlist.map(parse_playlist).transpose()?;
        if let Some(id) = id {
            self.library.playlist(id).ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST))?;
            let eligible = self.library.playlist_eligible(id, self.unlocked);
            let current = self.library.resolve(key.space(), self.unlocked);
            let item = current
                .filter(|item| eligible.contains(item))
                .or_else(|| eligible.first().copied())
                .ok_or_else(|| Response::err(ErrorCode::NotFound, NO_PLAYABLE))?;
            key.assignment_mut(&mut self.library).playlist = Some(id);
            self.set_rotation_cursor(Some(item), target, false);
            if everywhere {
                for assignment in self.library.placement.spaces.values_mut() {
                    assignment.playlist = None;
                    assignment.item = None;
                }
            }
        } else {
            // Unassigning a playlist preserves its last ordinary wallpaper, unlike Apply(None).
            key.assignment_mut(&mut self.library).playlist = None;
            if everywhere {
                for assignment in self.library.placement.spaces.values_mut() {
                    assignment.playlist = None;
                }
            }
        }
        self.persist_library();
        self.reapply();
        self.restart_rotation_for(target);
        Ok(ok(&serde_json::json!({"playlist":id,"target":target,"everywhere":everywhere})))
    }
}

pub(super) fn playlist_edit_fields(
    name: Option<String>,
    items: Option<&[String]>,
    interval_minutes: Option<u32>,
    shuffle: Option<bool>,
    auto_rotate: Option<bool>,
) -> Result<PlaylistEdit, Response> {
    Ok(PlaylistEdit { name, items: items.map(parse_members).transpose()?, interval_minutes, shuffle, auto_rotate })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(minutes: u32) -> Plan {
        Plan::new(Source::Legacy, minutes, false)
    }

    #[test]
    fn independent_deadlines_reset_only_changed_target_and_ignore_stale_tick() {
        let now = Instant::now();
        let a = Target::Default;
        let b = Target::Space("B".into());
        let plans = BTreeMap::from([(a.clone(), plan(1)), (b.clone(), plan(2))]);
        let mut rotation = Rotation::default();
        rotation.reconcile(plans.clone(), &[], now);
        let deadline_a = now + Duration::from_mins(1);
        let deadline_b = now + Duration::from_mins(2);
        assert_eq!(rotation.earliest(), Some(deadline_a));
        let old = Uuid::new_v4();
        let token = Uuid::new_v4();
        rotation.armed = Some(Armed { token, deadline: deadline_a, timer: None });
        assert!(rotation.due(old, deadline_b).is_none());
        assert_eq!(rotation.due(token, deadline_a), Some(vec![a.clone()]));
        assert_eq!(rotation.slots[&b].deadline, deadline_b);
        rotation.reconcile(plans, std::slice::from_ref(&a), deadline_a + Duration::from_secs(30));
        assert_eq!(rotation.slots[&a].deadline, deadline_a + Duration::from_secs(90));
        assert_eq!(rotation.slots[&b].deadline, deadline_b);
    }

    #[test]
    fn delayed_tick_batches_due_targets_once_without_catch_up() {
        let now = Instant::now();
        let target = Target::Space("A".into());
        let mut rotation = Rotation::default();
        rotation.reconcile(BTreeMap::from([(Target::Default, plan(1)), (target.clone(), plan(2))]), &[], now);
        let token = Uuid::new_v4();
        rotation.armed = Some(Armed { token, deadline: rotation.earliest().unwrap(), timer: None });
        let late = now + Duration::from_hours(4);
        assert_eq!(rotation.due(token, late), Some(vec![Target::Default, target.clone()]));
        assert_eq!(rotation.earliest(), Some(late + Duration::from_mins(1)));
        assert_eq!(rotation.slots[&target].deadline, late + Duration::from_mins(2));
        assert!(rotation.due(token, late).is_none());
    }

    fn item(id: u128) -> crate::model::Item {
        serde_json::from_value(serde_json::json!({"id":Uuid::from_u128(id),"kind":"image","title":"fixture","path":"fixture.png","added_at":"2024-01-01T00:00:00Z"})).unwrap()
    }

    #[test]
    fn disabled_or_empty_bound_lists_never_fall_into_legacy_and_lost_spaces_disarm() {
        let mut library = Library { items: vec![item(1), item(2), item(3)], ..Library::default() };
        let ids: Vec<_> = library.items.iter().map(|item| item.id).collect();
        let list = library
            .create_playlist(PlaylistEdit { name: Some("fixture".into()), items: Some(ids), ..PlaylistEdit::default() })
            .unwrap();
        let settings = crate::model::Settings { auto_rotate: true, ..Default::default() };
        assert_eq!(rotation_plans(&library, true, &settings, &[])[&Target::Default].source, Source::Legacy);
        library.placement.default.playlist = Some(list);
        library.placement.spaces.entry("S".into()).or_default().playlist = Some(list);
        let keys = ["S".to_string(), spaces::ALL_SPACES.to_string()];
        assert_eq!(rotation_plans(&library, true, &settings, &keys).len(), 2);
        assert_eq!(rotation_plans(&library, true, &settings, &[]).len(), 1);
        library.playlist_mut(list).unwrap().auto_rotate = false;
        assert!(rotation_plans(&library, true, &settings, &keys).is_empty());
        library.playlist_mut(list).unwrap().auto_rotate = true;
        library.items[0].playable = false;
        library.items[1].playable = false;
        assert!(rotation_plans(&library, true, &settings, &keys).is_empty());
        assert!(repair_assignments(&mut library, true));
        assert_eq!(library.placement.default.item, Some(Uuid::from_u128(3)));
        assert_eq!(library.placement.spaces["S"].item, Some(Uuid::from_u128(3)));
    }

    #[test]
    fn explicit_empty_space_binding_does_not_inherit_the_default_wallpaper() {
        let mut library = Library { items: vec![item(1)], ..Library::default() };
        library.placement.default.item = Some(Uuid::from_u128(1));
        let list =
            library.create_playlist(PlaylistEdit { name: Some("empty".into()), ..PlaylistEdit::default() }).unwrap();
        library.placement.spaces.entry("S".into()).or_default().playlist = Some(list);
        assert_eq!(library.resolve(Some("S"), true), None);
        assert!(library.blanked("S"));
        assert_eq!(library.resolve(Some("other"), true), Some(Uuid::from_u128(1)));
        library.delete_playlist(list, None).unwrap();
        assert_eq!(library.resolve(Some("S"), true), Some(Uuid::from_u128(1)));
    }

    #[test]
    fn sealed_mixed_list_suspends_even_with_two_public_members_and_restores_on_unlock() {
        let mut library = Library { items: vec![item(1), item(2), item(3)], ..Library::default() };
        let vault = library.create_folder("Vault".into());
        library.folders[0].locked = true;
        library.items[0].folder = Some(vault);
        let mixed = library
            .create_playlist(PlaylistEdit {
                name: Some("mixed".into()),
                items: Some(vec![Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)]),
                ..Default::default()
            })
            .unwrap();
        let public = library
            .create_playlist(PlaylistEdit {
                name: Some("public".into()),
                items: Some(vec![Uuid::from_u128(2), Uuid::from_u128(3)]),
                ..Default::default()
            })
            .unwrap();
        library.placement.default =
            Assignment { item: Some(Uuid::from_u128(1)), playlist: Some(mixed), ..Default::default() };
        library.placement.spaces.insert(
            "S".into(),
            Assignment { item: Some(Uuid::from_u128(2)), playlist: Some(public), ..Default::default() },
        );
        let known = ["S".into()];
        let settings = crate::model::Settings::default();
        assert_eq!(library.playlist_eligible(mixed, false).len(), 2);
        assert!(sealed_playlist(&library, false, &Target::Default));
        assert!(!sealed_playlist(&library, false, &Target::Space("S".into())));
        let now = Instant::now();
        let mut rotation = Rotation::default();
        rotation.reconcile(rotation_plans(&library, true, &settings, &known), &[], now);
        assert_eq!(rotation.slots.len(), 2);
        let locked = now + Duration::from_secs(5);
        rotation.reconcile(rotation_plans(&library, false, &settings, &known), &[], locked);
        assert_eq!(rotation.slots.len(), 1);
        assert!(!rotation.slots.contains_key(&Target::Default));
        assert!(!repair_assignments(&mut library, false));
        assert_eq!(library.placement.default.item, Some(Uuid::from_u128(1)));
        assert_eq!(library.resolve(None, false), Some(Uuid::from_u128(2)));
        assert_eq!(report(&library, false).playlists[0].id, public);
        let unlocked = locked + Duration::from_secs(10);
        rotation.reconcile(rotation_plans(&library, true, &settings, &known), &[], unlocked);
        assert_eq!(rotation.slots[&Target::Default].deadline, unlocked + Duration::from_mins(30));
        assert_eq!(rotation.slots[&Target::Space("S".into())].deadline, now + Duration::from_mins(30));
        assert_eq!(library.resolve(None, true), Some(Uuid::from_u128(1)));
        assert!(!sealed_playlist(&library, true, &Target::Default));
    }

    #[test]
    fn private_playlist_report_redacts_names_members_and_bindings_and_retains_raw_cursor() {
        let mut library = Library { items: vec![item(1), item(2)], ..Library::default() };
        let vault = library.create_folder("Vault".into());
        library.folders[0].locked = true;
        library.items[0].folder = Some(vault);
        let private = library
            .create_playlist(PlaylistEdit {
                name: Some("private playlist".into()),
                items: Some(vec![Uuid::from_u128(1), Uuid::from_u128(2)]),
                ..PlaylistEdit::default()
            })
            .unwrap();
        library.placement.default =
            Assignment { item: Some(Uuid::from_u128(1)), playlist: Some(private), ..Assignment::default() };
        let locked = serde_json::to_value(report(&library, false)).unwrap();
        assert_eq!(locked, serde_json::json!({"playlists":[], "assignments":[]}));
        assert_eq!(report(&library, true).playlists.len(), 1);
        assert!(!repair_assignments(&mut library, false));
        assert_eq!(library.placement.default.item, Some(Uuid::from_u128(1)));
        assert_eq!(library.resolve(None, false), Some(Uuid::from_u128(2)));
    }
}
