//! Playlist assignment and independent rotation deadlines. One main-thread timer serves all targets.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

use objc2::rc::Retained;
use objc2_foundation::NSTimer;
use proto::{ApplyTarget, DirectAssignmentTarget, ErrorCode, KeyCombo, Response, Transition};
use serde::Serialize;
use uuid::Uuid;

use super::{App, Event, LOCKED, Selection, ok, parse_item, privacy};
use crate::engine::{VideoEndState, VideoEndWatch};
use crate::model::{
    Assignment, CalendarKey, DailySlot, ItemId, Library, Playlist, PlaylistEdit, PlaylistError, PlaylistId,
    PlaylistSchedule,
};
#[cfg(test)]
use crate::platform::spaces;
use crate::platform::{cancel_timer, schedule_timer};
use crate::playlist::{self, Direction, ShuffleCycle};
use crate::{hotkey, random, rules};

// Darwin's uptime clock stops during sleep. Rotation intervals use elapsed time since boot, including sleep,
// without treating a change of the civil clock as time spent playing.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Instant(Duration);

impl Instant {
    fn now() -> Self {
        unsafe extern "C" {
            fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
        }
        // SAFETY: this macOS scalar clock query takes no pointers.
        Self(Duration::from_nanos(unsafe { clock_gettime_nsec_np(libc::CLOCK_MONOTONIC_RAW) }))
    }

    fn saturating_duration_since(self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
}

impl std::ops::Add<Duration> for Instant {
    type Output = Self;

    fn add(self, interval: Duration) -> Self {
        Self(self.0 + interval)
    }
}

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

// These independent policy flags mirror the stored playlist options.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    source: Source,
    interval: Duration,
    shuffle: bool,
    calendar: bool,
    wait_video_end: bool,
    change_while_paused: bool,
}

impl Plan {
    fn new(source: Source, minutes: u32, shuffle: bool) -> Self {
        Self {
            source,
            interval: Duration::from_mins(u64::from(minutes.clamp(1, 1440))),
            shuffle,
            calendar: false,
            wait_video_end: false,
            change_while_paused: false,
        }
    }

    fn for_playlist(list: &Playlist) -> Self {
        let mut plan = Self::new(Source::Playlist(list.id), list.interval_minutes, list.shuffle);
        plan.calendar = matches!(list.schedule, PlaylistSchedule::Daily { .. } | PlaylistSchedule::Weekly { .. });
        if plan.calendar {
            plan.interval = Duration::from_mins(1);
        }
        plan.wait_video_end = !plan.calendar && list.wait_video_end;
        plan.change_while_paused = list.change_while_paused;
        plan
    }
}

/// Civil time is the source of truth for calendar playlists. No history of
/// missed wall-clock events is retained across a sleep, DST jump or restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Occurrence {
    date: jiff::civil::Date,
    key: CalendarKey,
}

struct CivilNow {
    zoned: jiff::Zoned,
    weekday: usize,
    minute: u16,
}

impl CivilNow {
    fn current() -> Self {
        Self::at(jiff::Timestamp::now(), jiff::tz::TimeZone::system())
    }

    fn at(timestamp: jiff::Timestamp, zone: jiff::tz::TimeZone) -> Self {
        let zoned = timestamp.to_zoned(zone);
        let weekday = usize::try_from(zoned.weekday().to_monday_zero_offset()).unwrap_or(0);
        let minute = u16::try_from(i16::from(zoned.hour()) * 60 + i16::from(zoned.minute())).unwrap_or(0);
        Self { zoned, weekday, minute }
    }

    fn occurrence(&self, schedule: &PlaylistSchedule) -> Option<(Occurrence, Option<ItemId>)> {
        let slot = schedule.calendar_slot(self.weekday, self.minute)?;
        Some((Occurrence { date: self.zoned.date(), key: slot.key }, slot.item))
    }

    // A real local boundary or time-zone offset transition, whichever comes first.
    fn next_boundary_timestamp(&self, schedule: &PlaylistSchedule) -> Option<jiff::Timestamp> {
        let next = match schedule {
            PlaylistSchedule::Daily { slots } if !slots.is_empty() => {
                slots.iter().find(|slot| slot.start_minute > self.minute).map_or(1440, |slot| slot.start_minute)
            }
            PlaylistSchedule::Weekly { .. } => 1440,
            _ => return None,
        };
        let date = if next == 1440 { self.zoned.date().tomorrow().ok()? } else { self.zoned.date() };
        let minute = next % 1440;
        let hour = i8::try_from(minute / 60).ok()?;
        let minute = i8::try_from(minute % 60).ok()?;
        let civil = date.at(hour, minute, 0, 0);
        let zone = self.zoned.time_zone();
        let current = self.zoned.timestamp();
        let boundary = zone.to_ambiguous_timestamp(civil);
        let transition = zone.following(current).next().map(|change| change.timestamp());
        [boundary.earlier().ok(), boundary.later().ok()]
            .into_iter()
            .flatten()
            // Jiff resolves a nonexistent civil minute by shifting it into a
            // different hour. Such a timestamp is not a timeline boundary.
            // The real offset transition still triggers a current-state check.
            .filter(|timestamp| timestamp.to_zoned(zone.clone()).datetime() == civil)
            .chain(transition)
            .filter(|timestamp| *timestamp > current)
            .min()
    }

    fn next_boundary(&self, schedule: &PlaylistSchedule) -> Option<f64> {
        self.next_boundary_timestamp(schedule)
            .map(|timestamp| self.zoned.timestamp().duration_until(timestamp).as_secs_f64())
    }
}

struct Wait {
    watch: VideoEndWatch,
    expires: Instant,
    hard_deadline: Instant,
    last_remaining: f64,
}

fn watchdog_delay(remaining: f64) -> Duration {
    // Notification is exact; slow/wedged decoders cannot leave a permanent wait.
    Duration::from_secs_f64((remaining + 1.0).clamp(0.25, 60.0))
}

fn wait_expiry(remaining: f64) -> Duration {
    Duration::from_secs_f64((remaining + 30.0).clamp(30.0, 24.0 * 60.0 * 60.0))
}

fn refreshed_wait_expiry(
    now: Instant,
    previous: Instant,
    hard: Instant,
    last_remaining: f64,
    remaining: f64,
) -> Instant {
    // Real progress, playback-rate changes or seeks can alter the predicted
    // end. A stalled item with unchanged remaining time cannot perpetually
    // renew its watchdog, and no wait can exceed the hard 24-hour bound.
    if now < hard && (last_remaining - remaining).abs() > 0.05 {
        return (now + wait_expiry(remaining)).min(hard);
    }
    previous
}

fn continuation(
    state: VideoEndState,
    signaled: bool,
    same_target: bool,
    now: Instant,
    expires: Instant,
) -> Option<Instant> {
    if !signaled
        && same_target
        && now < expires
        && let VideoEndState::Pending(remaining) = state
    {
        return Some((now + watchdog_delay(remaining)).min(expires));
    }
    None
}

struct Slot {
    plan: Plan,
    deadline: Instant,
    cycle: ShuffleCycle,
    suspended: bool,
    manual_override: Option<Occurrence>,
    wait: Option<Wait>,
}

impl Slot {
    fn new(plan: Plan, now: Instant) -> Self {
        Self {
            plan,
            deadline: if plan.calendar { now } else { now + plan.interval },
            cycle: ShuffleCycle::default(),
            suspended: false,
            manual_override: None,
            wait: None,
        }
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

fn direct_timer_reset(target: &DirectAssignmentTarget) -> &'static [Target] {
    match target {
        DirectAssignmentTarget::GlobalDefault | DirectAssignmentTarget::ReplaceAll => &[Target::Default],
        DirectAssignmentTarget::Display { .. } | DirectAssignmentTarget::DisplaySpace { .. } => &[],
    }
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

    fn reconcile_active(
        &mut self,
        active: &BTreeMap<Target, Plan>,
        retained: BTreeMap<Target, Plan>,
        reset: &[Target],
        now: Instant,
    ) {
        let mut plans = active.clone();
        for (key, plan) in retained {
            if self.slots.get(&key).is_some_and(|slot| slot.plan == plan) {
                plans.entry(key).or_insert(plan);
            }
        }
        self.reconcile(plans, reset, now);
        for (key, slot) in &mut self.slots {
            slot.suspended = !active.contains_key(key);
        }
    }

    fn earliest(&self) -> Option<Instant> {
        self.slots.values().filter(|slot| !slot.suspended).map(|slot| slot.deadline).min()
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
            // Minute boundary and video waits should not receive a multi-second
            // tolerance inherited from the ordinary long interval timers.
            if self
                .slots
                .values()
                .any(|slot| !slot.suspended && slot.deadline == deadline && (slot.plan.calendar || slot.wait.is_some()))
            {
                timer.setTolerance((seconds * 0.1).min(1.0));
            }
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
            if !slot.suspended && slot.deadline <= now {
                due.push(target.clone());
                // No catch-up storm after sleep or an overdue main-loop callback.
                if slot.wait.is_none() {
                    slot.deadline = now + slot.plan.interval;
                }
            }
        }
        Some(due)
    }
}

fn calendar_has_eligible(schedule: &PlaylistSchedule, eligible: &[ItemId]) -> bool {
    let eligible: HashSet<_> = eligible.iter().copied().collect();
    match schedule {
        PlaylistSchedule::Daily { slots } => slots.iter().any(|slot| eligible.contains(&slot.item)),
        PlaylistSchedule::Weekly { days } => days.iter().flatten().any(|id| eligible.contains(id)),
        _ => false,
    }
}

fn rotation_plans(
    library: &Library,
    unlocked: bool,
    settings: &crate::model::Settings,
    known: &[String],
) -> BTreeMap<Target, Plan> {
    let mut plans = BTreeMap::new();
    let known = super::unique_primary_spaces(known);
    let mut eligible = BTreeMap::new();
    for (target, assignment) in assigned_targets(library) {
        if target.space().is_some_and(|space| !known.contains(space)) {
            continue;
        }
        if let Some(id) = assignment.playlist {
            if let Some(list) = library.playlist(id)
                && list.auto_rotate
                && !matches!(list.schedule, PlaylistSchedule::Manual)
                && (unlocked || !library.playlist_private(id))
            {
                let plan = Plan::for_playlist(list);
                let count = *eligible.entry(id).or_insert_with(|| {
                    let ids = library.playlist_eligible(id, unlocked);
                    if plan.calendar { usize::from(calendar_has_eligible(&list.schedule, &ids)) } else { ids.len() }
                });
                // Calendar state is meaningful with one member too (a manual
                // override or unavailable day); a timer needs two candidates.
                if count >= if plan.calendar { 1 } else { 2 } {
                    plans.insert(target, plan);
                }
            }
            // A bound playlist never falls through to whole-library rotation, even while empty or disabled.
        } else if target == Target::Default
            && settings.auto_rotate
            && library
                .items
                .iter()
                .filter(|item| item.is_playable() && (unlocked || !library.is_private(item)))
                .take(2)
                .count()
                >= 2
        {
            plans.insert(target, Plan::new(Source::Legacy, settings.rotate_minutes, settings.shuffle));
        }
    }
    plans
}

pub(super) fn repair_assignments(library: &mut Library, unlocked: bool) -> bool {
    repair_assignments_for(library, unlocked, None)
}

/// Passive source recovery is scoped to actual admitted logical origins:
/// repairing one active playlist must not rewrite a dormant raw cursor.
fn repair_assignments_for(library: &mut Library, unlocked: bool, active: Option<&BTreeSet<Target>>) -> bool {
    // Keep a valid raw current member even if locked. The existing privacy resolver provides a safe substitute.
    let mut changed = Vec::new();
    let playable: HashSet<ItemId> = library.items.iter().filter(|item| item.playable).map(|item| item.id).collect();
    let mut first = BTreeMap::new();
    for (target, assignment) in assigned_targets(library) {
        if active.is_some_and(|targets| !targets.contains(&target)) {
            continue;
        }
        let Some(id) = assignment.playlist else { continue };
        let Some(list) = library.playlist(id) else { continue };
        let current = assignment.item.filter(|item| list.items.contains(item) && playable.contains(item));
        let next = current.or_else(|| {
            *first.entry(id).or_insert_with(|| {
                if (!unlocked && library.playlist_private(id))
                    || matches!(list.schedule, PlaylistSchedule::Daily { .. } | PlaylistSchedule::Weekly { .. })
                {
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

fn merge_transition(list: Option<&Transition>, explicit: Option<&Transition>) -> Transition {
    let pick = |f: fn(&Transition) -> Option<proto::TransitionKind>| explicit.and_then(f).or_else(|| list.and_then(f));
    let mut merged = Transition {
        kind: pick(|value| value.kind),
        duration: explicit.and_then(|value| value.duration).or_else(|| list.and_then(|value| value.duration)),
        bezier: explicit.and_then(|value| value.bezier).or_else(|| list.and_then(|value| value.bezier)),
        angle: explicit.and_then(|value| value.angle).or_else(|| list.and_then(|value| value.angle)),
        pos: explicit.and_then(|value| value.pos).or_else(|| list.and_then(|value| value.pos)),
        invert_y: explicit.and_then(|value| value.invert_y).or_else(|| list.and_then(|value| value.invert_y)),
        wave: explicit.and_then(|value| value.wave).or_else(|| list.and_then(|value| value.wave)),
    };
    merged.normalize();
    merged
}

fn can_advance(plan: Plan, paused: bool, verdict: &rules::Verdict) -> bool {
    verdict.action.keeps_running() && (!paused || plan.change_while_paused)
}

fn calendar_choice(current: Option<ItemId>, eligible: &[ItemId], scheduled: Option<ItemId>) -> Option<ItemId> {
    scheduled.filter(|id| eligible.contains(id)).or_else(|| current.filter(|id| eligible.contains(id)))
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
        !self.update_install_reserved() && repair_assignments(&mut self.library, self.unlocked)
    }

    pub(super) fn repair_active_playlist_assignments(&mut self) -> bool {
        if self.update_install_reserved() {
            return false;
        }
        let active = self.active_live_targets().iter().map(Target::from_apply).collect();
        repair_assignments_for(&mut self.library, self.unlocked, Some(&active))
    }

    fn rotation_plans(&self) -> BTreeMap<Target, Plan> {
        let origins = self.active_live_targets();
        let known: Vec<String> = origins
            .iter()
            .filter_map(|target| match target {
                ApplyTarget::Default => None,
                ApplyTarget::Space { space } => Some(space.clone()),
            })
            .collect();
        let mut plans = rotation_plans(&self.library, self.unlocked, &self.settings, &known);
        if !origins.contains(&ApplyTarget::Default) {
            plans.remove(&Target::Default);
        }
        plans
    }

    fn reconcile_rotation(&mut self, active: &BTreeMap<Target, Plan>, reset: &[Target], now: Instant) {
        let absent: Vec<_> = self
            .rotation
            .slots
            .keys()
            .filter(|key| !active.contains_key(*key))
            .filter_map(|key| key.space().map(str::to_owned))
            .collect();
        // Keep only unchanged, previously admitted assignments. A temporary omission is not an edit.
        let retained = if self.rotation.slots.keys().any(|key| !active.contains_key(key)) {
            rotation_plans(&self.library, true, &self.settings, &absent)
        } else {
            BTreeMap::new()
        };
        self.rotation.reconcile_active(active, retained, reset, now);
        self.sync_wait_policy(active, now);
    }

    fn sync_rotations(&mut self, reset: &[Target]) -> bool {
        if self.is_staging() || self.stopped || self.mutation_busy() {
            return false;
        }
        let plans = self.rotation_plans();
        let now = Instant::now();
        self.reconcile_rotation(&plans, reset, now);
        let changed = self.refresh_calendars(now);
        self.publish_rotation_changes(&changed);
        self.rotation.arm(Instant::now());
        !changed.is_empty()
    }

    pub(super) fn restart_rotation(&mut self) {
        self.sync_rotations(&[]);
    }

    /// A typed logical mutation may reconcile the scheduler's admitted
    /// origins, but cannot publish calendar changes or invoke a system setter
    /// in this call. The normal next scheduler event evaluates its own proof.
    pub(super) fn restart_rotation_after_direct_assignment(&mut self, target: &DirectAssignmentTarget) {
        if self.is_staging() || self.stopped || self.mutation_busy() {
            return;
        }
        let plans = self.rotation_plans();
        let now = Instant::now();
        self.reconcile_rotation(&plans, direct_timer_reset(target), now);
        self.rotation.arm(now);
    }

    pub(super) fn restart_rotation_for(&mut self, target: &ApplyTarget) {
        self.sync_rotations(&[Target::from_apply(target)]);
    }

    pub(super) fn scheduled_playlist_member(&self, id: PlaylistId) -> Option<ItemId> {
        let list = self.library.playlist(id)?;
        CivilNow::current().occurrence(&list.schedule).and_then(|(_, item)| item)
    }

    pub(super) fn calendar_clock_changed(&mut self) {
        self.rotation.cancel();
        self.restart_rotation();
    }

    /// A desktop behind another one goes on, so that its new wallpaper is there before somebody comes back to it.
    fn sync_wait_policy(&mut self, active: &BTreeMap<Target, Plan>, now: Instant) {
        let visible = self.current_target().as_ref().map(Target::from_apply);
        let away = self.screen_locked || self.display_asleep || self.screensaver;
        let protected: BTreeSet<_> =
            self.rotation.slots.keys().filter(|key| self.holds_private_target(key)).cloned().collect();
        for (target, slot) in &mut self.rotation.slots {
            slot.suspended = away
                || !active.contains_key(target)
                || protected.contains(target)
                || !can_advance(slot.plan, self.paused, &self.verdict);
            if slot.wait.is_some() && (slot.suspended || visible.as_ref() != Some(target) || self.paused) {
                slot.wait.take();
                slot.deadline = now;
            }
        }
    }

    fn refresh_calendars(&mut self, now: Instant) -> Vec<Target> {
        if !self.rotation.slots.values().any(|slot| slot.plan.calendar) {
            return Vec::new();
        }
        let civil = CivilNow::current();
        let keys: Vec<_> = self
            .rotation
            .slots
            .iter()
            .filter(|(_, slot)| slot.plan.calendar)
            .map(|(target, _)| target.clone())
            .collect();
        let mut changed = Vec::new();
        for target in keys {
            let Some(slot) = self.rotation.slots.get_mut(&target) else { continue };
            let Source::Playlist(id) = slot.plan.source else { continue };
            if slot.suspended {
                continue;
            }
            let Some(list) = self.library.playlist(id) else { continue };
            let Some(seconds) = civil.next_boundary(&list.schedule) else {
                slot.suspended = true;
                continue;
            };
            slot.deadline = now + Duration::from_secs_f64(seconds);
            let occurrence = civil.occurrence(&list.schedule);
            if slot.manual_override.is_some() && occurrence.is_some_and(|(key, _)| slot.manual_override == Some(key)) {
                continue;
            }
            slot.manual_override = None;
            let current = target.assignment(&self.library).and_then(|assignment| assignment.item);
            let scheduled = occurrence.and_then(|(_, item)| item);
            if let Some(item) = scheduled {
                self.prepare_reference_candidates(&[item]);
            }
            let eligible = self.library.playlist_eligible(id, self.unlocked);
            let mut next = calendar_choice(current, &eligible, scheduled);
            if next.is_none()
                && current.is_some_and(|id| {
                    self.library.items.iter().any(|item| item.id == id && item.is_external() && !item.is_playable())
                })
            {
                next = current;
            }
            if next.is_some_and(|id| Some(id) != current && !self.source_ready(id)) {
                next = current.filter(|id| eligible.contains(id));
            }
            if current != next {
                self.set_rotation_cursor(next, &target.apply(), false);
                changed.push(target);
            }
        }
        changed
    }

    pub fn next_change(&self) -> Option<f64> {
        let current = self.current_target()?;
        self.validate_primary_target(&current, false).ok()?;
        let target = Target::from_apply(&current);
        if sealed_playlist(&self.library, self.unlocked, &target) {
            return None;
        }
        let slot = self.rotation.slots.get(&target)?;
        if !can_advance(slot.plan, self.paused, &self.verdict) || slot.suspended {
            return None;
        }
        if slot.plan.calendar {
            let Source::Playlist(id) = slot.plan.source else { return None };
            return CivilNow::current().next_boundary(&self.library.playlist(id)?.schedule);
        }
        if slot.wait.is_some() {
            return None;
        }
        Some(slot.deadline.saturating_duration_since(Instant::now()).as_secs_f64())
    }

    /// Honest preview of the next effective list member, without consuming
    /// shuffle state or disclosing sealed private metadata.
    pub fn playlist_next_preview(&self) -> Option<ItemId> {
        let current = self.current_target()?;
        self.validate_primary_target(&current, false).ok()?;
        let target = Target::from_apply(&current);
        if sealed_playlist(&self.library, self.unlocked, &target) {
            return None;
        }
        let id = target.assignment(&self.library)?.playlist?;
        let list = self.library.playlist(id)?;
        let eligible = self.library.playlist_eligible(id, self.unlocked);
        let current = target.assignment(&self.library).and_then(|entry| entry.item);
        match &list.schedule {
            PlaylistSchedule::Daily { .. } | PlaylistSchedule::Weekly { .. } if list.auto_rotate => {
                let civil = CivilNow::current();
                let next = civil.next_boundary_timestamp(&list.schedule)?;
                let after = CivilNow::at(next, civil.zoned.time_zone().clone());
                after.occurrence(&list.schedule).and_then(|(_, item)| item).filter(|item| eligible.contains(item))
            }
            PlaylistSchedule::Timer if list.auto_rotate && list.shuffle => None,
            _ => playlist::ordered(&eligible, current, Direction::Next),
        }
    }

    pub fn playlist_waiting_video(&self) -> bool {
        let Some(current) = self.current_target() else { return false };
        if self.validate_primary_target(&current, false).is_err() {
            return false;
        }
        let target = Target::from_apply(&current);
        !sealed_playlist(&self.library, self.unlocked, &target)
            && self.rotation.slots.get(&target).is_some_and(|slot| slot.wait.is_some())
    }

    fn playlist_transition(&self, target: &Target, request: Option<&Transition>) -> Transition {
        let list = target
            .assignment(&self.library)
            .and_then(|assignment| assignment.playlist)
            .and_then(|id| self.library.playlist(id));
        merge_transition(list.and_then(|list| list.transition.as_ref()), request)
    }

    fn publish_rotation_changes(&mut self, changed: &[Target]) {
        if changed.is_empty() {
            return;
        }
        // Only what can be seen gets a transition.
        let visible = self.visible_live_targets();
        let mut scoped = std::collections::HashMap::new();
        let mut global = None;
        for target in visible.iter().map(Target::from_apply).filter(|target| changed.contains(target)) {
            let preferred = self.playlist_transition(&target, None);
            let resolved = crate::engine::transition::resolve(&self.settings.transition, Some(&preferred));
            match target {
                Target::Default => global = Some(resolved),
                Target::Space(raw) => {
                    scoped.insert(raw, resolved);
                }
            }
        }
        self.persist_library();
        let playback = self.playback();
        self.engine.reapply_scoped(&self.library, &playback, global.as_ref(), &scoped);
        self.engine.refresh_desktop(&self.library, false);
        self.refresh_active_references();
        self.refresh_power();
        self.publish_status();
        self.publish_live_projection();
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
        if self.stopped || self.mutation_busy() {
            self.rotation.cancel();
            return;
        }
        let active = self.rotation_plans();
        self.reconcile_rotation(&active, &[], now);
        let Some(due) = self.rotation.due(generation, now) else { return };
        self.advance_rotations(due, now, None);
    }

    pub(super) fn playlist_video_ended(&mut self, token: ItemId) {
        if self.mutation_busy() || self.screen_locked || self.display_asleep || self.screensaver {
            return;
        }
        let target = self
            .rotation
            .slots
            .iter()
            .find(|(_, slot)| !slot.suspended && slot.wait.as_ref().is_some_and(|wait| wait.watch.token == token))
            .map(|(target, _)| target.clone());
        let Some(target) = target else { return };
        let valid = self.current_target().as_ref().map(Target::from_apply).as_ref() == Some(&target)
            && self
                .rotation
                .slots
                .get(&target)
                .and_then(|slot| slot.wait.as_ref())
                .is_some_and(|wait| self.engine.video_end_state(&wait.watch) != VideoEndState::Invalid);
        if !valid || self.stopped {
            return;
        }
        self.advance_rotations(vec![target], Instant::now(), Some(token));
    }

    fn advance_rotations(&mut self, due: Vec<Target>, now: Instant, completed: Option<ItemId>) {
        let plans = self.rotation_plans();
        let mut changed = Vec::new();
        // Reconcile current privacy, membership, policy, and target before any
        // late callback can consume the pending wait or advance a new list.
        let waiting_before = self.rotation.slots.values().filter(|slot| slot.wait.is_some()).count();
        for target in due {
            let Some(plan) = plans.get(&target).copied() else { continue };
            if self.rotation.slots.get(&target).is_none_or(|slot| {
                slot.plan != plan
                    || completed.is_some_and(|token| slot.wait.as_ref().is_none_or(|wait| wait.watch.token != token))
            }) || plan.calendar
                || self.holds_private_target(&target)
            {
                continue;
            }
            let ids = self.rotation_ids(&target);
            if ids.len() < 2 || !can_advance(plan, self.paused, &self.verdict) {
                if let Some(slot) = self.rotation.slots.get_mut(&target) {
                    slot.wait.take();
                    slot.deadline = now + plan.interval;
                }
                continue;
            }
            let current = self.library.resolve(target.space(), self.unlocked);
            let visible = self.current_target().as_ref().map(Target::from_apply).as_ref() == Some(&target);
            let waiting = self.rotation.slots.get_mut(&target).and_then(|slot| slot.wait.take());
            if let Some(mut wait) = waiting {
                let signaled = completed == Some(wait.watch.token);
                let state = self.engine.video_end_state(&wait.watch);
                if !signaled
                    && visible
                    && current == Some(wait.watch.item)
                    && let VideoEndState::Pending(remaining) = state
                {
                    wait.expires =
                        refreshed_wait_expiry(now, wait.expires, wait.hard_deadline, wait.last_remaining, remaining);
                    wait.last_remaining = remaining;
                }
                // Only an exact matching callback or actual clone advance
                // completes the wait. Watchdog checks no more than once/minute.
                if let Some(deadline) =
                    continuation(state, signaled, visible && current == Some(wait.watch.item), now, wait.expires)
                {
                    if let Some(slot) = self.rotation.slots.get_mut(&target) {
                        slot.deadline = deadline;
                        slot.wait = Some(wait);
                    }
                    continue;
                }
                // Changed node/Space, stopped renderer or hard watchdog: the
                // elapsed interval may advance without holding a dead decoder.
            } else if plan.wait_video_end
                && visible
                && !self.paused
                && let Some(item) = current
            {
                let token = ItemId::new_v4();
                if let Some(watch) = self.engine.watch_video_end(item, token) {
                    if let Some(slot) = self.rotation.slots.get_mut(&target) {
                        let remaining = watch.initial_remaining;
                        slot.deadline = now + watchdog_delay(remaining);
                        slot.wait = Some(Wait {
                            watch,
                            expires: now + wait_expiry(remaining),
                            hard_deadline: now + Duration::from_hours(24),
                            last_remaining: remaining,
                        });
                    }
                    continue;
                }
            }
            if let Some(slot) = self.rotation.slots.get_mut(&target) {
                slot.deadline = now + plan.interval;
            }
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
            if let Some(item) = next.filter(|item| Some(*item) != current)
                && self.source_ready(item)
            {
                self.set_rotation_cursor(Some(item), &target.apply(), false);
                changed.push(target);
            }
        }
        self.reconcile_rotation(&plans, &[], now);
        changed.extend(self.refresh_calendars(now));
        self.publish_rotation_changes(&changed);
        self.rotation.arm(Instant::now());
        // Updating the header after beginning or ending a video wait doesn't
        // need an extra render, but must be visible to the library UI.
        if changed.is_empty()
            && waiting_before != self.rotation.slots.values().filter(|slot| slot.wait.is_some()).count()
        {
            crate::ui::changed();
        }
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
        if let Err(error) = self.validate_primary_target(target, false) {
            return error;
        }
        let key = Target::from_apply(target);
        // Never expose the order or public subset of a hidden mixed playlist via manual stepping.
        if sealed_playlist(&self.library, self.unlocked, &key) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let raw: Vec<_> = key
            .assignment(&self.library)
            .and_then(|entry| entry.playlist)
            .and_then(|id| self.library.playlist(id))
            .map_or_else(
                || {
                    self.library
                        .items
                        .iter()
                        .filter(|item| self.unlocked || !self.library.is_private(item))
                        .map(|item| item.id)
                        .collect()
                },
                |list| list.items.clone(),
            );
        self.prepare_reference_candidates(&raw);
        let mut ids = self.rotation_ids(&key);
        let current = self.library.resolve(key.space(), self.unlocked);
        let mut next = None;
        for _ in 0..ids.len().min(16) {
            let candidate = match selection {
                Selection::Next => playlist::ordered(&ids, current, Direction::Next),
                Selection::Previous => playlist::ordered(&ids, current, Direction::Previous),
                Selection::Random => playlist::random(&ids, current, random::index),
            };
            let Some(candidate) = candidate else { break };
            if self.source_ready(candidate) {
                next = Some(candidate);
                break;
            }
            ids.retain(|id| *id != candidate);
        }
        let Some(item) = next else {
            let reason = if key.assignment(&self.library).is_some_and(|assignment| assignment.playlist.is_some()) {
                NO_PLAYABLE
            } else {
                "library is empty"
            };
            return Response::err(ErrorCode::NotFound, reason);
        };
        self.set_rotation_cursor(Some(item), target, false);
        let preferred = self.playlist_transition(&key, transition);
        self.persist_library();
        self.reapply_with(Some(&preferred));
        if let Some(slot) = self.rotation.slots.get_mut(&key).filter(|slot| slot.plan.calendar) {
            if let Source::Playlist(id) = slot.plan.source
                && let Some(list) = self.library.playlist(id)
            {
                slot.manual_override = CivilNow::current().occurrence(&list.schedule).map(|(key, _)| key);
            }
            self.rotation.arm(Instant::now());
        } else {
            self.restart_rotation_for(target);
        }
        ok(&serde_json::json!({"item":item.to_string()}))
    }

    pub(super) fn playlist_list(&self) -> Response {
        ok(&report(&self.library, self.unlocked))
    }

    pub(super) fn playlist_create(&mut self, edit: PlaylistEdit) -> Result<Response, Response> {
        let id = self.library.create_playlist(edit).map_err(model_error)?;
        if let Err(response) = self.register_playlist_binding(id) {
            self.library.playlists.retain(|list| list.id != id);
            return Err(response);
        }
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
        let previous =
            self.library.playlist(id).cloned().ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST))?;
        let placement = self.library.placement.clone();
        let reset: Vec<_> = assigned_targets(&self.library)
            .filter(|(_, assignment)| assignment.playlist == Some(id))
            .map(|(target, _)| target)
            .collect();
        self.library.edit_playlist(id, expected_revision, edit).map_err(model_error)?;
        let updated = self.library.playlist(id).expect("edited playlist still exists");
        if updated.revision == previous.revision {
            return Ok(ok(updated));
        }
        if updated.hotkey != previous.hotkey
            && let Err(response) = self.register_playlist_binding(id)
        {
            // Failed OS registration must not publish the other simultaneous
            // changes, invalidate the old shortcut or move a current cursor.
            if let Some(list) = self.library.playlist_mut(id) {
                *list = previous;
            }
            self.library.placement = placement;
            return Err(response);
        }
        self.repair_playlist_assignments();
        self.persist_library();
        if !self.sync_rotations(&reset) && !reset.is_empty() {
            self.reapply();
        }
        Ok(ok(&self.library.playlist(id)))
    }

    fn validate_playlist_binding(&self, id: PlaylistId, combo: &KeyCombo) -> Result<(), Response> {
        if let Err(err) = hotkey::validate_item(combo, &self.settings.hotkeys) {
            return Err(Response::err(ErrorCode::Invalid, super::validation_message(&self.strings, &err, combo)));
        }
        // Never name a private playlist/item in a collision response. A hidden
        // assignment still reserves its configured shortcut against duplicates.
        if self
            .library
            .items
            .iter()
            .any(|entry| entry.hotkey.as_ref().is_some_and(|bound| hotkey::same(&bound.combo, combo)))
            || self
                .library
                .playlists
                .iter()
                .any(|list| list.id != id && list.hotkey.as_ref().is_some_and(|bound| hotkey::same(bound, combo)))
        {
            return Err(Response::err(ErrorCode::Invalid, "This shortcut is already assigned. Choose another."));
        }
        Ok(())
    }

    fn register_playlist_binding(&mut self, id: PlaylistId) -> Result<(), Response> {
        let combo = self.library.playlist(id).and_then(|list| list.hotkey.clone());
        if let Some(combo) = combo {
            self.validate_playlist_binding(id, &combo)?;
            if self.shortcut_recording {
                return Err(Response::err(ErrorCode::Busy, "Finish recording the shortcut before saving."));
            }
            if self.unlocked || !self.library.playlist_private(id) {
                self.hotkeys
                    .register_playlist(id, &combo)
                    .map_err(|error| Response::err(ErrorCode::Invalid, super::register_message(error)))?;
            } else {
                self.hotkeys.unregister_playlist(id);
            }
        } else {
            self.hotkeys.unregister_playlist(id);
        }
        self.playlist_hotkey_failures.remove(&id);
        Ok(())
    }

    pub(super) fn sync_playlist_hotkeys(&mut self) {
        if self.is_staging() {
            return;
        }
        let visible: HashSet<_> = visible_playlists(&self.library, self.unlocked)
            .into_iter()
            .filter(|list| list.hotkey.is_some())
            .map(|list| list.id)
            .collect();
        for id in self.hotkeys.registered_playlists() {
            if self.shortcut_recording || !visible.contains(&id) {
                self.hotkeys.unregister_playlist(id);
            }
        }
        self.playlist_hotkey_failures.retain(|id, _| visible.contains(id));
        if self.shortcut_recording {
            return;
        }
        for id in visible {
            if let Err(response) = self.register_playlist_binding(id)
                && let proto::ResponseBody::Err(error) = response.body
            {
                self.playlist_hotkey_failures.insert(id, error.message);
            }
        }
    }

    pub fn playlist_hotkey_failure(&self, id: PlaylistId) -> Option<&str> {
        self.playlist_hotkey_failures.get(&id).map(String::as_str)
    }

    pub(super) fn run_playlist_hotkey(&mut self, id: PlaylistId) {
        if self.is_staging() {
            return;
        }
        if self.mutation_busy() || self.shortcut_recording || (!self.unlocked && self.library.playlist_private(id)) {
            return;
        }
        let Some(target) = self.current_target() else { return };
        if Target::from_apply(&target).assignment(&self.library).is_some_and(|entry| entry.playlist == Some(id)) {
            return;
        }
        let _ = self.playlist_assign(Some(&id.to_string()), &target, false);
    }

    pub(super) fn playlist_delete(&mut self, id: &str, expected_revision: Option<u64>) -> Result<Response, Response> {
        let id = parse_playlist(id)?;
        let bound = assigned_targets(&self.library).any(|(_, assignment)| assignment.playlist == Some(id))
            || self.library.placement.display_targets.assignments().any(|assignment| assignment.playlist == Some(id));
        self.library.delete_playlist(id, expected_revision).map_err(model_error)?;
        self.hotkeys.unregister_playlist(id);
        self.playlist_hotkey_failures.remove(&id);
        self.persist_library();
        if bound {
            self.reapply();
            self.restart_rotation();
        }
        Ok(ok(&serde_json::json!({"deleted":true})))
    }

    /// Stop exactly this playlist at every bound target; unrelated list/legacy
    /// placements are untouched, and each target retains its current wallpaper.
    pub fn stop_playlist(&mut self, id: PlaylistId) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if self.library.playlist(id).is_none() {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        }
        if !self.unlocked && self.library.playlist_private(id) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        if self.library.clear_playlist_assignments(id) {
            self.persist_library();
            self.restart_rotation();
            self.reapply();
        }
        ok(&serde_json::json!({"stopped":true}))
    }

    pub(super) fn playlist_assign(
        &mut self,
        playlist: Option<&str>,
        target: &ApplyTarget,
        everywhere: bool,
    ) -> Result<Response, Response> {
        if let Some(error) = self.staging_forbidden() {
            return Err(error);
        }
        self.validate_primary_target(target, everywhere)?;
        let key = Target::from_apply(target);
        let id = playlist.map(parse_playlist).transpose()?;
        if let Some(id) = id {
            let list = self.library.playlist(id).ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST))?;
            if !self.unlocked && self.library.playlist_private(id) {
                return Err(Response::err(ErrorCode::Locked, LOCKED));
            }
            let mut raw = list.items.clone();
            if let Some(scheduled) = self.scheduled_playlist_member(id) {
                raw.insert(0, scheduled);
            }
            self.prepare_reference_candidates(&raw);
            self.request_reference_checks(&raw);
            let list = self.library.playlist(id).ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST))?;
            let eligible = self.library.playlist_eligible(id, self.unlocked);
            if !playlist::assignable_or_checking(&eligible, &raw, &self.library.items) {
                return Err(Response::err(ErrorCode::NotFound, NO_PLAYABLE));
            }
            let current = self.library.resolve(key.space(), self.unlocked);
            let item = if matches!(list.schedule, PlaylistSchedule::Daily { .. } | PlaylistSchedule::Weekly { .. }) {
                calendar_choice(
                    current,
                    &eligible,
                    CivilNow::current().occurrence(&list.schedule).and_then(|(_, item)| item),
                )
            } else if list.start_first {
                eligible.first().copied()
            } else {
                current.filter(|item| eligible.contains(item)).or_else(|| eligible.first().copied())
            };
            let item = item.filter(|id| self.source_ready(*id));
            key.assignment_mut(&mut self.library).playlist = Some(id);
            self.set_rotation_cursor(item, target, false);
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
        let preferred = self.playlist_transition(&key, None);
        self.persist_library();
        self.reapply_with(Some(&preferred));
        self.restart_rotation_for(target);
        Ok(ok(&serde_json::json!({"playlist":id,"target":target,"everywhere":everywhere})))
    }
}

pub(super) fn playlist_edit_fields(
    mut edit: PlaylistEdit,
    items: Option<&[String]>,
    schedule: Option<&proto::PlaylistSchedule>,
) -> Result<PlaylistEdit, Response> {
    edit.items = items.map(parse_members).transpose()?;
    edit.schedule = schedule.map(schedule_from_wire).transpose()?;
    Ok(edit)
}

fn schedule_from_wire(schedule: &proto::PlaylistSchedule) -> Result<PlaylistSchedule, Response> {
    Ok(match schedule {
        proto::PlaylistSchedule::Timer => PlaylistSchedule::Timer,
        proto::PlaylistSchedule::Manual => PlaylistSchedule::Manual,
        proto::PlaylistSchedule::Daily { slots } => PlaylistSchedule::Daily {
            slots: slots
                .iter()
                .map(|slot| {
                    Ok(DailySlot {
                        id: slot
                            .id
                            .parse()
                            .map_err(|_| Response::err(ErrorCode::Invalid, "Invalid schedule slot ID."))?,
                        start_minute: slot.start_minute,
                        item: parse_item(&slot.item)?,
                    })
                })
                .collect::<Result<Vec<_>, Response>>()?,
        },
        proto::PlaylistSchedule::Weekly { days } => {
            let mut parsed = [None; 7];
            for (slot, item) in parsed.iter_mut().zip(days) {
                *slot = item.as_deref().map(parse_item).transpose()?;
            }
            PlaylistSchedule::Weekly { days: parsed }
        }
    })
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
    fn direct_global_choice_restarts_same_plan_but_typed_scope_preserves_independent_deadlines() {
        // Fixed instants and deterministic shuffle; no timer, app, OS setter
        // or real source. The direct Global/Replace All decision must reset
        // the legacy global slot even when its Plan compares deeply equal.
        let now = Instant::now();
        let near_deadline = now + Duration::from_secs(59);
        let global = Target::Default;
        let other = Target::Space("verified-other".into());
        let plans = BTreeMap::from([
            (global.clone(), Plan::new(Source::Legacy, 1, true)),
            (other.clone(), Plan::new(Source::Playlist(Uuid::from_u128(101)), 2, true)),
        ]);
        let ids = [1_u128, 2, 3].map(Uuid::from_u128);
        let display = "00000000-0000-4000-8000-000000000001".to_owned();
        let space = "00000000-0000-4000-8000-000000000002".to_owned();
        for (target, resets_global) in [
            (DirectAssignmentTarget::GlobalDefault, true),
            (DirectAssignmentTarget::ReplaceAll, true),
            (DirectAssignmentTarget::Display { display: display.clone() }, false),
            (DirectAssignmentTarget::DisplaySpace { display, space }, false),
        ] {
            let mut rotation = Rotation::default();
            rotation.reconcile(plans.clone(), &[], now);
            for key in [&global, &other] {
                assert_eq!(rotation.slots.get_mut(key).unwrap().cycle.choose(&ids, Some(ids[0]), |_| 0), Some(ids[1]));
            }
            rotation.reconcile(plans.clone(), direct_timer_reset(&target), near_deadline);
            let expected_global = if resets_global { near_deadline } else { now } + Duration::from_mins(1);
            assert_eq!(rotation.slots[&global].deadline, expected_global);
            assert_eq!(rotation.slots[&other].deadline, now + Duration::from_mins(2));
            let expected_next = if resets_global { ids[1] } else { ids[2] };
            assert_eq!(
                rotation.slots.get_mut(&global).unwrap().cycle.choose(&ids, Some(ids[0]), |_| 0),
                Some(expected_next)
            );
            assert_eq!(rotation.slots.get_mut(&other).unwrap().cycle.choose(&ids, Some(ids[0]), |_| 0), Some(ids[2]));
        }
        // Replace All may remove explicit legacy Space origins entirely;
        // reconciliation filters them without creating a typed timer.
        let mut rotation = Rotation::default();
        rotation.reconcile(plans.clone(), &[], now);
        let global_only = BTreeMap::from([(global.clone(), plans[&global])]);
        rotation.reconcile(global_only, direct_timer_reset(&DirectAssignmentTarget::ReplaceAll), near_deadline);
        assert_eq!(rotation.slots.len(), 1);
        assert_eq!(rotation.earliest(), Some(near_deadline + Duration::from_mins(1)));
    }

    #[test]
    fn an_inactive_timer_keeps_its_deadline_and_fires_once_on_return() {
        let now = Instant::now();
        let mut rotation = Rotation::default();
        let target = Target::Default;
        let plans = BTreeMap::from([(target.clone(), plan(1))]);
        rotation.reconcile(plans.clone(), &[], now);
        let deadline = now + Duration::from_mins(1);
        rotation.reconcile_active(&BTreeMap::new(), plans.clone(), &[], now + Duration::from_secs(40));
        assert_eq!(rotation.earliest(), None);
        let late = now + Duration::from_mins(4);
        rotation.reconcile_active(&plans, BTreeMap::new(), &[], late);
        assert_eq!(rotation.earliest(), Some(deadline));
        let token = Uuid::new_v4();
        rotation.armed = Some(Armed { token, deadline, timer: None });
        assert_eq!(rotation.due(token, late), Some(vec![target]));
        assert!(rotation.due(token, late).is_none());
        assert_eq!(rotation.earliest(), Some(late + Duration::from_mins(1)));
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
    fn passive_active_reference_repair_preserves_dormant_empty_cursor_and_safe_history() {
        let mut library = Library { items: vec![item(1), item(2)], ..Library::default() };
        let list = library
            .create_playlist(PlaylistEdit {
                name: Some("fixture".into()),
                items: Some(vec![Uuid::from_u128(1), Uuid::from_u128(2)]),
                ..Default::default()
            })
            .unwrap();
        let dormant = "old unverified";
        library.placement.default.playlist = Some(list);
        library.placement.spaces.entry(dormant.into()).or_default().playlist = Some(list);
        let before = library.placement.spaces[dormant].clone();
        assert!(repair_assignments_for(&mut library, true, Some(&BTreeSet::from([Target::Default]))));
        assert_eq!(library.placement.default.item, Some(Uuid::from_u128(1)));
        assert_eq!(library.placement.spaces[dormant], before);
        assert!(!library.placement.safe.contains_key(dormant));
        assert!(repair_assignments(&mut library, true), "explicit normalization retains previous behavior");
        assert_eq!(library.placement.spaces[dormant].item, Some(Uuid::from_u128(1)));
    }

    #[test]
    fn only_desktops_that_are_there_rotate_and_the_others_keep_their_playlists() {
        let mut library = Library { items: vec![item(1), item(2)], ..Library::default() };
        let list = library
            .create_playlist(PlaylistEdit {
                name: Some("fixture".into()),
                items: Some(library.items.iter().map(|item| item.id).collect()),
                ..PlaylistEdit::default()
            })
            .unwrap();
        library.placement.default.playlist = Some(list);
        for key in ["verified", "", spaces::ALL_SPACES, "duplicate", "disconnected"] {
            library.placement.spaces.entry(key.into()).or_default().playlist = Some(list);
        }
        let before = library.clone();
        let settings = crate::model::Settings::default();
        let known = ["verified", "", spaces::ALL_SPACES, "duplicate", "duplicate"].map(str::to_owned);
        let plans = rotation_plans(&library, true, &settings, &known);
        // The first desktop has an empty name.
        let first = Target::Space(String::new());
        assert_eq!(
            plans.keys().cloned().collect::<Vec<_>>(),
            [Target::Default, first.clone(), Target::Space("verified".into())]
        );
        assert_eq!(
            rotation_plans(&library, true, &settings, &[String::new()]).keys().cloned().collect::<Vec<_>>(),
            [Target::Default, first]
        );
        assert_eq!(library, before);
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

    #[test]
    fn empty_or_unplayable_calendar_does_not_arm_minute_wake() {
        let mut library = Library { items: vec![item(1), item(2)], ..Library::default() };
        let ids = vec![Uuid::from_u128(1), Uuid::from_u128(2)];
        let id = library
            .create_playlist(PlaylistEdit {
                name: Some("calendar".into()),
                items: Some(ids.clone()),
                schedule: Some(PlaylistSchedule::Weekly { days: [None; 7] }),
                ..PlaylistEdit::default()
            })
            .unwrap();
        library.placement.default.playlist = Some(id);
        let settings = crate::model::Settings { auto_rotate: true, ..Default::default() };
        assert!(rotation_plans(&library, true, &settings, &[]).is_empty());
        library.playlist_mut(id).unwrap().schedule = PlaylistSchedule::Weekly { days: [Some(ids[0]); 7] };
        assert!(rotation_plans(&library, true, &settings, &[])[&Target::Default].calendar);
        library.items[0].playable = false;
        assert!(rotation_plans(&library, true, &settings, &[]).is_empty());
    }

    #[test]
    fn calendar_local_time_handles_spring_gap_fall_fold_and_zone_jump() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let daily = PlaylistSchedule::Daily {
            slots: vec![
                DailySlot { id: Uuid::from_u128(101), start_minute: 0, item: a },
                DailySlot { id: Uuid::from_u128(102), start_minute: 120, item: b },
                DailySlot { id: Uuid::from_u128(103), start_minute: 180, item: c },
            ],
        };
        let zone = jiff::tz::db().get("America/New_York").unwrap();
        let get = |text: &str| CivilNow::at(text.parse().unwrap(), zone.clone());
        assert_eq!(get("2026-03-08T06:59:59Z").occurrence(&daily).unwrap().1, Some(a));
        assert_eq!(get("2026-03-08T07:00:00Z").occurrence(&daily).unwrap().1, Some(c));
        // If a segment spans the gap, the current civil minute still belongs to it.
        let mut spans = daily.clone();
        if let PlaylistSchedule::Daily { slots } = &mut spans {
            slots[2].start_minute = 210;
        }
        assert_eq!(get("2026-03-08T07:15:00Z").occurrence(&spans).unwrap().1, Some(b));
        assert_eq!(get("2026-11-01T05:30:00Z").occurrence(&daily), get("2026-11-01T06:30:00Z").occurrence(&daily));
        let pacific = jiff::tz::db().get("America/Los_Angeles").unwrap();
        // At 07:00 UTC, Pacific is still PST on the previous civil date.
        let previous_day = CivilNow::at("2026-03-08T07:00:00Z".parse().unwrap(), pacific.clone());
        assert_eq!(previous_day.zoned.date().to_string(), "2026-03-07");
        assert_eq!(previous_day.minute, 23 * 60);
        assert_eq!(previous_day.occurrence(&daily).unwrap().1, Some(c));
        // At 08:30 UTC, Pacific is 00:30, so the same absolute instant
        // genuinely selects different daily segments in the two zones.
        let same: jiff::Timestamp = "2026-03-08T08:30:00Z".parse().unwrap();
        let utc = CivilNow::at(same, jiff::tz::TimeZone::UTC);
        let la = CivilNow::at(same, pacific);
        assert_eq!(utc.occurrence(&daily).unwrap().1, Some(c));
        assert_eq!(la.occurrence(&daily).unwrap().1, Some(a));
        assert_eq!(get("2026-03-08T06:59:59Z").next_boundary(&daily), Some(1.0));
        // 02:30 is nonexistent; do not predict Jiff's shifted 01:30/03:30
        // as if it were the user's chosen actual boundary.
        if let PlaylistSchedule::Daily { slots } = &mut spans {
            slots[1].start_minute = 150;
        }
        let before_gap = get("2026-03-08T06:00:00Z");
        assert_eq!(before_gap.next_boundary(&spans), Some(3600.0));
        let actual = CivilNow::at(before_gap.next_boundary_timestamp(&spans).unwrap(), zone);
        assert_eq!(actual.occurrence(&spans).unwrap().1, Some(b));
    }

    #[test]
    fn weekly_occurrence_expires_at_midnight_even_when_item_repeats() {
        let item = Uuid::from_u128(1);
        let week = PlaylistSchedule::Weekly { days: [Some(item), Some(item), None, None, None, None, None] };
        let get = |text: &str| CivilNow::at(text.parse().unwrap(), jiff::tz::TimeZone::UTC);
        let monday = get("2026-03-02T23:59:00Z");
        let tuesday = get("2026-03-03T00:00:00Z");
        let wed = get("2026-03-04T00:00:00Z");
        assert_ne!(monday.occurrence(&week).unwrap().0, tuesday.occurrence(&week).unwrap().0);
        assert_eq!(monday.occurrence(&week).unwrap().1, tuesday.occurrence(&week).unwrap().1);
        assert_eq!(monday.next_boundary(&week), Some(60.0));
        assert_eq!(wed.occurrence(&week).unwrap().1, None);
        assert_eq!(calendar_choice(Some(item), &[item], None), Some(item));
        assert_eq!(calendar_choice(Some(item), &[], None), None);
    }

    #[test]
    fn playlist_pause_override_never_bypasses_a_safety_verdict() {
        let mut plan = Plan::new(Source::Playlist(Uuid::new_v4()), 1, false);
        let running = rules::Verdict::default();
        let paused = rules::Verdict { action: rules::Action::Pause, cause: None };
        let stopped = rules::Verdict { action: rules::Action::Stop, cause: None };
        assert!(can_advance(plan, false, &running));
        assert!(!can_advance(plan, true, &running));
        plan.change_while_paused = true;
        assert!(can_advance(plan, true, &running));
        assert!(!can_advance(plan, true, &paused));
        assert!(!can_advance(plan, false, &stopped));
    }

    #[test]
    fn video_wait_watchdog_rate_change_extends_only_with_progress_and_hard_cap() {
        let now = Instant::now();
        let expiry = now + Duration::from_secs(30);
        let hard = now + Duration::from_mins(2);
        let later = now + Duration::from_secs(10);
        assert_eq!(refreshed_wait_expiry(later, expiry, hard, 40.0, 40.0), expiry);
        assert_eq!(refreshed_wait_expiry(later, expiry, hard, 40.0, 1000.0), hard);
        assert_eq!(refreshed_wait_expiry(hard, expiry, hard, 1000.0, 500.0), expiry);
    }

    #[test]
    fn video_wait_watchdog_does_not_skip_matching_live_loop_or_stall_forever() {
        let now = Instant::now();
        let expires = now + Duration::from_secs(30);
        assert_eq!(
            continuation(VideoEndState::Pending(10.0), false, true, now, expires),
            Some(now + Duration::from_secs(11))
        );
        assert_eq!(continuation(VideoEndState::Pending(1000.0), false, true, now, expires), Some(expires));
        assert_eq!(continuation(VideoEndState::Pending(10.0), true, true, now, expires), None);
        assert_eq!(continuation(VideoEndState::Ended, false, true, now, expires), None);
        assert_eq!(continuation(VideoEndState::Pending(10.0), false, false, now, expires), None);
        assert_eq!(continuation(VideoEndState::Pending(10.0), false, true, expires, expires), None);
        assert_eq!(wait_expiry(1e8), Duration::from_hours(24));
    }

    #[test]
    fn playlist_transition_is_fieldwise_with_explicit_command_precedence() {
        let list = Transition { kind: Some(proto::TransitionKind::Fade), duration: Some(3.0), ..Transition::default() };
        let command = Transition { kind: Some(proto::TransitionKind::None), ..Transition::default() };
        let merged = merge_transition(Some(&list), Some(&command));
        assert_eq!(merged.kind, Some(proto::TransitionKind::None));
        assert_eq!(merged.duration, Some(3.0));
        assert!(merged.angle.is_none());
    }
}
