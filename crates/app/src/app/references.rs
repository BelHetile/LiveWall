//! External references are read-only sources, not managed assets. A transient
//! unavailability never removes their UUID, options, or playlist membership.
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use objc2::rc::Retained;
use objc2_foundation::NSTimer;
use proto::{ApplyTarget, ErrorCode, Response, ResponseBody};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{AddReport, App, Event, LOCKED, NO_SUCH_ITEM, checked_lock_time, ok, parse_item, post};
use crate::import::{self, ImportError, StagedReferences, StagedUserImport};
use crate::media::thumb;
use crate::model::{
    Availability, FolderId, Item, ItemId, ItemKind, Library, LockAssignment, PlaylistId, SourceFingerprint,
};
use crate::paths::{Paths, Visibility};
use crate::platform::{cancel_timer, schedule_timer};

const CHECK_INTERVAL: Duration = Duration::from_secs(30);
const MAX_PENDING: usize = 16;
const MANAGED_ONLY: &str =
    "Copy the file into LiveWall before changing the wallpaper or moving it into a private folder.";

#[derive(Default)]
pub(super) struct ReferenceWork {
    // A permit belongs to one exact observed-source attempt, not merely the
    // item UUID. A stale duplicate must never free its successor's slot.
    pending: RefCell<HashMap<ItemId, Uuid>>,
    checked: RefCell<HashMap<ItemId, Instant>>,
    mutations: HashSet<ItemId>,
    timer: Option<Retained<NSTimer>>,
    lock_intent: Option<Uuid>,
    scan_offsets: BTreeMap<ReferenceScanOrigin, usize>,
    scan_origin_cursor: usize,
    manual_scan_cursor: usize,
    invalidated: HashSet<ItemId>,
    reconcile: HashSet<ItemId>,
    reconcile_queued: bool,
}

impl ReferenceWork {
    fn prune(&mut self, library: &crate::model::Library) {
        let all: HashSet<_> = library.items.iter().map(|item| item.id).collect();
        let external: HashSet<_> = library.items.iter().filter(|item| item.is_external()).map(|item| item.id).collect();
        self.checked.borrow_mut().retain(|id, _| external.contains(id));
        self.invalidated.retain(|id| all.contains(id));
        self.reconcile.retain(|id| all.contains(id));
    }
    fn queue_reconcile(&mut self, id: ItemId) -> bool {
        self.reconcile.insert(id);
        !std::mem::replace(&mut self.reconcile_queued, true)
    }
    fn take_reconcile(&mut self) -> HashSet<ItemId> {
        self.reconcile_queued = false;
        std::mem::take(&mut self.reconcile)
    }
    fn admit_check(&self, key: &ReferenceKey) -> bool {
        let mut pending = self.pending.borrow_mut();
        if pending.len() >= MAX_PENDING || pending.contains_key(&key.id) {
            return false;
        }
        pending.insert(key.id, key.attempt);
        true
    }

    fn owns_check(&self, key: &ReferenceKey) -> bool {
        self.pending.borrow().get(&key.id) == Some(&key.attempt)
    }

    fn settle_check(&self, key: &ReferenceKey, current: bool) -> bool {
        let mut pending = self.pending.borrow_mut();
        if pending.get(&key.id) != Some(&key.attempt) {
            return false;
        }
        pending.remove(&key.id);
        drop(pending);
        if current {
            self.checked.borrow_mut().insert(key.id, Instant::now());
        } else {
            self.checked.borrow_mut().remove(&key.id);
        }
        true
    }

    fn observe_availability(&mut self, id: ItemId, before: Availability, desired: Availability) -> ObservationChange {
        if before == desired {
            return ObservationChange::Unchanged;
        }
        if desired == Availability::Available {
            self.invalidated.remove(&id);
        } else {
            self.invalidated.insert(id);
        }
        if self.queue_reconcile(id) { ObservationChange::Schedule } else { ObservationChange::Coalesced }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObservationChange {
    Unchanged,
    Coalesced,
    Schedule,
}

pub enum Observed {
    Unchanged,
    Reprobed(Box<Item>),
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceKey {
    id: ItemId,
    path: String,
    fingerprint: SourceFingerprint,
    attempt: Uuid,
}

impl ReferenceKey {
    fn capture(item: &Item) -> Option<Self> {
        Some(Self {
            id: item.id,
            path: item.path.clone(),
            fingerprint: *item.source_fingerprint()?,
            attempt: Uuid::new_v4(),
        })
    }
    fn matches(&self, item: &Item) -> bool {
        self.id == item.id && self.path == item.path && item.source_fingerprint() == Some(&self.fingerprint)
    }
    fn current<'a>(&self, library: &'a crate::model::Library) -> Option<&'a Item> {
        library.items.iter().find(|item| self.matches(item) && !library.is_private(item))
    }
}

pub(super) fn normalized_sample_time(kind: ItemKind, duration: f64, time: f32) -> f32 {
    if matches!(kind, ItemKind::Video | ItemKind::Gif)
        && duration.is_finite()
        && duration > 0.0
        && time.is_finite()
        && time >= 0.0
        && f64::from(time) < duration
    {
        time
    } else {
        0.0
    }
}

pub(super) fn normalize_assignment_samples(placement: &mut crate::model::Placement, item: &Item) {
    for lock in [&mut placement.lock, &mut placement.shortcut_lock_back].into_iter().flatten() {
        if lock.item == item.id {
            lock.time = normalized_sample_time(item.kind, item.duration, lock.time);
        }
    }
}

// A fresh media probe replaces only the media/source fields. All existing
// wallpaper identity, user settings, folder and named playlist references stay.
fn preserve(mut media: Item, old: &Item) -> Item {
    media.id = old.id;
    media.title.clone_from(&old.title);
    media.added_at = old.added_at;
    media.folder = old.folder;
    media.mode = old.mode;
    media.modes.clone_from(&old.modes);
    media.volume = old.volume;
    media.speed = old.speed;
    media.muted = old.muted;
    media.still_time = normalized_sample_time(media.kind, media.duration, old.still_time);
    media.hotkey.clone_from(&old.hotkey);
    media.properties.clone_from(&old.properties);
    media.workshop = old.workshop;
    media
}

fn single(report: import::Report, kind: ItemKind) -> Result<Item, Response> {
    let mut items = report.imported.into_iter();
    let item = items
        .next()
        .map(|imported| imported.item)
        .ok_or_else(|| Response::err(ErrorCode::Media, "The selected file is not a supported playable source."))?;
    if item.kind != kind || items.next().is_some() {
        return Err(Response::err(ErrorCode::Invalid, "Select one file of the same wallpaper type."));
    }
    Ok(item)
}

fn bounded_candidates(ids: &[ItemId], states: &HashMap<ItemId, Availability>, cursor: usize) -> Vec<ItemId> {
    if ids.is_empty() {
        return Vec::new();
    }
    let cursor = cursor % ids.len();
    let ordered = || ids[cursor..].iter().chain(&ids[..cursor]).copied();
    let mut checked = HashSet::new();
    ordered()
        .filter(|id| states.get(id) == Some(&Availability::Unknown))
        .chain(ordered().filter(|id| states.get(id) == Some(&Availability::Unavailable)))
        .filter(|id| checked.insert(*id))
        .take(MAX_PENDING)
        .collect()
}

// Retain the explicitly selected first ID, then discover Unknown sources
// before rechecking already-known viewport neighbors. Order and dedup stable.
fn prioritized_checks(ids: &[ItemId], states: &HashMap<ItemId, Availability>, slots: usize) -> Vec<ItemId> {
    let mut seen = HashSet::new();
    ids.first()
        .into_iter()
        .chain(ids.iter().filter(|id| states.get(id) == Some(&Availability::Unknown)))
        .chain(ids.iter())
        .copied()
        .filter(|id| states.contains_key(id) && seen.insert(*id))
        .take(slots)
        .collect()
}

/// An inherited origin shares one candidate scan, not one scan per live
/// window. Dormant assignments and the history of shortcuts are never
/// hidden native demand. A sealed mixed list's members are not scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ReferenceScanOrigin {
    Global,
    Playlist(PlaylistId),
}

#[derive(Default)]
struct ReferenceDemand {
    active: Vec<ItemId>,
    groups: BTreeMap<ReferenceScanOrigin, Vec<ItemId>>,
    // Managed or external media on actual active origins may need an
    // immediate reconciliation; only external IDs get passive probes.
    runtime: HashSet<ItemId>,
}

impl ReferenceDemand {
    fn contains(&self, id: ItemId) -> bool {
        self.runtime.contains(&id) || self.groups.values().any(|ids| ids.contains(&id))
    }

    fn relevant(&self, changed: &HashSet<ItemId>) -> bool {
        changed.iter().any(|id| self.contains(*id))
    }

    fn is_empty(&self) -> bool {
        self.active.is_empty() && self.groups.values().all(Vec::is_empty)
    }
}

fn reference_demand(
    library: &Library,
    targets: &[ApplyTarget],
    unlocked: bool,
    auto_rotate: bool,
    live_items: impl IntoIterator<Item = ItemId>,
    scheduled: impl Fn(PlaylistId) -> Option<ItemId>,
) -> ReferenceDemand {
    let live_items: Vec<_> = live_items.into_iter().collect();
    if targets.is_empty() && live_items.is_empty() {
        return ReferenceDemand::default();
    }
    let external: HashSet<_> = library
        .items
        .iter()
        .filter(|item| item.is_external() && !library.is_private(item))
        .map(|item| item.id)
        .collect();
    let mut demand = ReferenceDemand::default();
    let mut seen = HashSet::new();
    let mut add_active = |demand: &mut ReferenceDemand, id, probe| {
        demand.runtime.insert(id);
        if probe && external.contains(&id) && seen.insert(id) {
            demand.active.push(id);
        }
    };
    for id in live_items.into_iter().chain(library.lock_screen().map(|lock| lock.item)) {
        add_active(&mut demand, id, true);
    }
    for target in targets {
        let assignment = match target {
            ApplyTarget::Default => Some(&library.placement.default),
            ApplyTarget::Space { space } => library.placement.spaces.get(space),
        };
        let Some(assignment) = assignment else { continue };
        let sealed = !unlocked && assignment.playlist.is_some_and(|id| library.playlist_private(id));
        if let Some(id) = assignment.item {
            // Include unavailable raw desired external even when absent
            // from live_items; do not probe a sealed list's hidden cursor.
            add_active(&mut demand, id, !sealed);
        }
        if let Some(list) = assignment.playlist.and_then(|id| library.playlist(id)) {
            if !sealed && list.auto_rotate {
                match &list.schedule {
                    crate::model::PlaylistSchedule::Timer => {
                        demand
                            .groups
                            .entry(ReferenceScanOrigin::Playlist(list.id))
                            .or_insert_with(|| list.items.iter().copied().filter(|id| external.contains(id)).collect());
                    }
                    crate::model::PlaylistSchedule::Daily { .. } | crate::model::PlaylistSchedule::Weekly { .. } => {
                        if let Some(id) = scheduled(list.id) {
                            add_active(&mut demand, id, true);
                        }
                    }
                    crate::model::PlaylistSchedule::Manual => {}
                }
            }
        } else if target == &ApplyTarget::Default && assignment.playlist.is_none() && auto_rotate {
            demand.groups.entry(ReferenceScanOrigin::Global).or_insert_with(|| {
                library.items.iter().filter(|item| external.contains(&item.id)).map(|item| item.id).collect()
            });
        }
    }
    demand
}

/// Round-robin shared bounded budget, preserving each active origin's moving
/// frontier. At most limit * bounded active groups attempts even on duplicate
/// entries; no dormant group history or unbounded duplicate traversal.
fn reference_scan_batch(
    groups: &BTreeMap<ReferenceScanOrigin, Vec<ItemId>>,
    offsets: &mut BTreeMap<ReferenceScanOrigin, usize>,
    origin_cursor: &mut usize,
    limit: usize,
) -> Vec<ItemId> {
    offsets.retain(|origin, _| groups.contains_key(origin));
    if groups.is_empty() || limit == 0 {
        return Vec::new();
    }
    let ordered: Vec<_> = groups.iter().collect();
    let start = *origin_cursor % ordered.len();
    *origin_cursor = (start + 1) % ordered.len();
    let mut taken = BTreeMap::<ReferenceScanOrigin, usize>::new();
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for _ in 0..limit {
        let mut attempted = false;
        for &(origin, ids) in ordered[start..].iter().chain(&ordered[..start]) {
            if ids.is_empty() {
                continue;
            }
            let count = taken.entry(*origin).or_default();
            if *count >= ids.len() {
                continue;
            }
            *count += 1;
            attempted = true;
            let offset = offsets.entry(*origin).or_default();
            let index = *offset % ids.len();
            *offset = (index + 1) % ids.len();
            let id = ids[index];
            if seen.insert(id) {
                result.push(id);
                if result.len() >= limit {
                    return result;
                }
            }
        }
        if !attempted {
            break;
        }
    }
    result
}

fn passive_demand(library: &crate::model::Library, build: impl FnOnce() -> ReferenceDemand) -> Option<ReferenceDemand> {
    if !library.items.iter().any(Item::is_external) {
        return None;
    }
    let demand = build();
    (!demand.is_empty()).then_some(demand)
}

fn reference_source_valid(paths: &crate::paths::Paths, item: &Item) -> bool {
    item.kind.supports_reference()
        && item.source_fingerprint().is_some_and(|expected| {
            if item.availability == Availability::Available {
                import::reference_matches(Path::new(&item.path), expected)
            } else {
                import::validate_reference(paths, item).is_ok_and(|observed| observed.fingerprint == *expected)
            }
        })
}

/// The wallpapers of the library that could not be found when they were needed, and whose place is on this disk.
fn missing_on(library: &Library, volume: &Path) -> Vec<ItemId> {
    let missing = |item: &&Item| {
        return !item.is_external()
            && item.availability == Availability::Unavailable
            && Path::new(&item.path).starts_with(volume);
    };
    return library.items.iter().filter(missing).map(|item| item.id).collect();
}

/// Before 2.4.0 a copy could be locked like its original, and nobody could turn, move or delete it.
fn owned_availability(paths: &Paths, item: &Item, visibility: Visibility) -> Availability {
    let Ok(file) = paths.managed_item_path(item, visibility) else { return Availability::Unavailable };
    if let Err(error) = scene::files::unlock(&file) {
        tracing::warn!(%error, "cannot unlock a wallpaper of the library");
    }
    return Availability::Available;
}

impl App {
    pub(super) fn validate_startup_sources(&mut self) {
        let private: HashSet<_> =
            self.library.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        for item in &mut self.library.items {
            if item.is_external() {
                // References use an independent availability probe after load.
                // A reference illegally placed into a sealed folder must never render.
                item.availability = if item.folder.is_some_and(|id| private.contains(&id)) {
                    Availability::Unavailable
                } else {
                    Availability::Unknown
                };
            } else {
                let visibility = Visibility::from(item.folder.is_some_and(|id| private.contains(&id)));
                item.availability = owned_availability(&self.paths, item, visibility);
            }
        }
    }

    pub(super) fn reference_jobs_idle(&self) -> bool {
        self.references.pending.borrow().is_empty()
            && self.references.mutations.is_empty()
            && !self.references.reconcile_queued
    }

    pub(super) fn reference_update_idle(&self) -> bool {
        // Passive probes are safe to abandon: their matching completion
        // releases the permit but cannot publish or re-probe a model row.
        self.references.mutations.is_empty()
            && self.references.lock_intent.is_none()
            && !self.references.reconcile_queued
    }

    pub(super) fn stop_reference_checks(&mut self) {
        cancel_timer(self.references.timer.take());
    }

    pub(super) fn prune_reference_bookkeeping(&mut self) {
        self.references.prune(&self.library);
        // Pending worker ownership remains counted until its actual completion.
    }

    fn queue_reference_reconcile(&mut self, id: ItemId) {
        if self.references.queue_reconcile(id) {
            post(Event::ReferenceReconcile);
        }
    }

    pub(super) fn reconcile_reference_changes(&mut self) {
        let changed = self.references.take_reconcile();
        if changed.is_empty() || self.mutation_busy() || self.stopped {
            return;
        }
        let demand = self.active_reference_demand();
        if demand.relevant(&changed) {
            for id in changed.into_iter().filter(|id| demand.contains(*id)) {
                self.engine.forget(id);
            }
            if self.repair_active_playlist_assignments() {
                self.persist_library();
            }
            self.restart_rotation();
            self.reapply();
        }
        // Only actual observed availability/metadata changes rebuild the
        // projection, not each worker's release of a queue permit.
        crate::ui::changed();
    }

    pub fn request_reference_checks(&self, ids: &[ItemId]) {
        if self.mutation_busy() {
            return;
        }
        let now = Instant::now();
        let pending = self.references.pending.borrow();
        let checked = self.references.checked.borrow();
        let slots = MAX_PENDING.saturating_sub(pending.len());
        if slots == 0 {
            return;
        }
        // Skip cooldown/pending IDs before indexing any library rows. Index
        // only requested IDs (no metadata reads for hidden/unrequested rows).
        let candidates: HashSet<_> = ids
            .iter()
            .copied()
            .filter(|id| {
                !pending.contains_key(id)
                    && !self.references.mutations.contains(id)
                    && checked.get(id).is_none_or(|stamp| now.saturating_duration_since(*stamp) >= CHECK_INTERVAL)
            })
            .collect();
        drop(checked);
        drop(pending);
        if candidates.is_empty() {
            return;
        }
        let external: HashMap<_, _> = self
            .library
            .items
            .iter()
            .filter(|item| candidates.contains(&item.id) && item.is_external() && !self.library.is_private(item))
            .map(|item| (item.id, item))
            .collect();
        let states = external.iter().map(|(id, item)| (*id, item.availability)).collect();
        for id in prioritized_checks(ids, &states, slots) {
            if self.references.pending.borrow().len() >= MAX_PENDING {
                break;
            }
            let Some(item) = external.get(&id).map(|item| (*item).clone()) else {
                continue;
            };
            let Some(key) = ReferenceKey::capture(&item) else { continue };
            if !self.references.admit_check(&key) {
                continue;
            }
            let paths = self.paths.clone();
            let policy = self.probe_policy();
            self.handle.spawn(async move {
                let paths_for_check = paths.clone();
                let item_for_check = item.clone();
                let found =
                    tokio::task::spawn_blocking(move || import::validate_reference(&paths_for_check, &item_for_check))
                        .await;
                let result = match found {
                    Ok(Ok(snapshot)) if snapshot.fingerprint == key.fingerprint => Observed::Unchanged,
                    Ok(Ok(snapshot)) => match StagedReferences::stage(paths.clone(), vec![snapshot.path], policy).await
                    {
                        Ok(staged) => {
                            let media = tokio::task::spawn_blocking(move || {
                                staged.publish(&paths).ok().and_then(|report| single(report, item.kind).ok())
                            })
                            .await
                            .ok()
                            .flatten();
                            media.map_or(Observed::Unavailable, |item| Observed::Reprobed(Box::new(item)))
                        }
                        Err(_) => Observed::Unavailable,
                    },
                    _ => Observed::Unavailable,
                };
                post(Event::ReferenceChecked { key, result });
            });
        }
    }

    fn active_reference_demand(&self) -> ReferenceDemand {
        reference_demand(
            &self.library,
            &self.active_live_targets(),
            self.unlocked,
            self.settings.auto_rotate,
            self.engine.live_items().chain(self.engine.typed_reference_items(&self.library)),
            |id| self.scheduled_playlist_member(id),
        )
    }

    /// A disk is there, maybe again. Nothing else tells that the files of the library and the linked ones are back.
    pub(super) fn disk_mounted(&mut self, volume: &Path) {
        crate::media::av::open_anew();
        if self.is_staging() || self.mutation_busy() || self.stopped {
            return;
        }
        for item in missing_on(&self.library, volume) {
            self.source_ready(item);
        }
        self.engine.on_mounted(volume, &self.library);
        self.references.checked.borrow_mut().clear();
        crate::ui::reference_slot_available();
        self.reapply();
    }

    pub(super) fn refresh_active_references(&mut self) {
        if self.is_staging() || self.mutation_busy() || self.stopped {
            return;
        }
        let Some(demand) = passive_demand(&self.library, || self.active_reference_demand()) else {
            self.stop_reference_checks();
            return;
        };
        // Do not advance the scan frontier while every worker permit is
        // occupied. Reserve remaining capacity for actual active probes
        // before rotating candidate origins; viewport refill is independent.
        let pending = self.references.pending.borrow();
        let checked = self.references.checked.borrow();
        let slots = MAX_PENDING.saturating_sub(pending.len());
        let now = Instant::now();
        let active_due = demand
            .active
            .iter()
            .filter(|id| {
                !pending.contains_key(id)
                    && !self.references.mutations.contains(id)
                    && checked.get(id).is_none_or(|stamp| now.saturating_duration_since(*stamp) >= CHECK_INTERVAL)
            })
            .count();
        drop(checked);
        drop(pending);
        if slots != 0 {
            let batch = reference_scan_batch(
                &demand.groups,
                &mut self.references.scan_offsets,
                &mut self.references.scan_origin_cursor,
                slots.saturating_sub(active_due),
            );
            let mut active = demand.active;
            active.extend(batch);
            self.request_reference_checks(&active);
        }
        if self.references.timer.is_none() {
            self.references.timer = Some(schedule_timer(CHECK_INTERVAL.as_secs_f64(), true, || Event::ReferenceTick));
        }
    }

    // Revalidate one candidate at the actual render/selection boundary. No
    // full-library file stat scan is performed as part of rotation.
    pub(super) fn source_ready(&mut self, id: ItemId) -> bool {
        if self.is_staging() && !self.source_path_available(id) {
            return false;
        }
        if self.mutation_busy() {
            return false;
        }
        let Some(item) = self.library.items.iter().find(|item| item.id == id) else { return false };
        let valid = if item.is_external() {
            !self.library.is_private(item) && reference_source_valid(&self.paths, item)
        } else {
            self.paths.managed_item_path(item, self.library.visibility(item)).is_ok()
        };
        let external = item.is_external();
        let desired = if valid { Availability::Available } else { Availability::Unavailable };
        let previous = item.availability;
        if let Some(item) = self.library.items.iter_mut().find(|item| item.id == id) {
            item.availability = desired;
        }
        if valid {
            self.references.invalidated.remove(&id);
            if previous != desired {
                self.queue_reference_reconcile(id);
            }
        } else {
            let newly_invalidated = self.references.invalidated.insert(id);
            if newly_invalidated || previous != desired {
                self.engine.forget(id);
                self.queue_reference_reconcile(id);
            }
            if external {
                if previous == Availability::Available {
                    self.references.checked.borrow_mut().remove(&id);
                }
                self.request_reference_checks(&[id]);
            }
        }
        self.library.items.iter().find(|item| item.id == id).is_some_and(Item::is_playable)
    }

    pub(super) fn check_list_references(&mut self) {
        // Explicit CLI/UI list queries validate a bounded first batch now and
        // enqueue further visible metadata checks asynchronously.
        let ids: Vec<_> = self
            .library
            .items
            .iter()
            .filter(|item| item.is_external() && !self.library.is_private(item))
            .map(|item| item.id)
            .collect();
        for id in ids.iter().take(MAX_PENDING) {
            self.source_ready(*id);
        }
        self.request_reference_checks(&ids);
    }

    pub(super) fn prepare_reference_candidates(&mut self, ids: &[ItemId]) {
        let states: HashMap<_, _> = self
            .library
            .items
            .iter()
            .filter(|item| {
                item.is_external() && !self.library.is_private(item) && item.availability != Availability::Available
            })
            .map(|item| (item.id, item.availability))
            .collect();
        let chosen = bounded_candidates(ids, &states, self.references.manual_scan_cursor);
        if !ids.is_empty() {
            self.references.manual_scan_cursor = (self.references.manual_scan_cursor + MAX_PENDING) % ids.len();
        }
        for id in chosen {
            self.source_ready(id);
        }
        self.request_reference_checks(ids);
    }

    pub(super) fn reference_checked(&mut self, key: &ReferenceKey, result: Observed) -> bool {
        // Reject duplicate/foreign attempt completions before any model or
        // cooldown effect. A real permit release only asks the currently
        // visible viewport to refill its bounded reference demand.
        if !self.references.owns_check(key) {
            return false;
        }
        let old = if self.mutation_busy() || self.references.mutations.contains(&key.id) {
            None
        } else {
            key.current(&self.library).cloned()
        };
        if !self.references.settle_check(key, old.is_some()) {
            return false;
        }
        crate::ui::reference_slot_available();
        let Some(old) = old else { return false };
        let desired = match result {
            // The worker verified this exact key. Actual decoders independently revalidate at open.
            Observed::Unchanged => Availability::Available,
            Observed::Reprobed(media) => {
                if media.path == old.path
                    && media
                        .source_fingerprint()
                        .is_some_and(|new| key.fingerprint.identity.accepts_observation(&new.identity))
                {
                    let updated = preserve(*media, &old);
                    if self.commit_reference(&old, updated, true).is_ok() {
                        return true;
                    }
                }
                Availability::Unavailable
            }
            Observed::Unavailable => Availability::Unavailable,
        };
        let change = self.references.observe_availability(key.id, old.availability, desired);
        if change != ObservationChange::Unchanged {
            if let Some(item) = self.library.items.iter_mut().find(|item| key.matches(item)) {
                item.availability = desired;
            }
            if desired == Availability::Unavailable {
                self.engine.forget(key.id);
            }
            if change == ObservationChange::Schedule {
                post(Event::ReferenceReconcile);
            }
        }
        change != ObservationChange::Unchanged
    }

    fn commit_reference(&mut self, old: &Item, replacement: Item, passive: bool) -> Result<Response, Response> {
        // Re-probed inactive viewport items update durable metadata without
        // rebuilding an unrelated desktop. Explicit relink/managed-copy of
        // an active source still invalidates and reconciles the actual use.
        let relevant = self.active_reference_demand().contains(old.id);
        let mut next = self.library.clone();
        let Some(item) = next
            .items
            .iter_mut()
            .find(|item| item.id == old.id && item.storage == old.storage && item.path == old.path)
        else {
            return Err(Response::err(ErrorCode::Invalid, "Wallpaper changed; try again."));
        };
        *item = replacement;
        normalize_assignment_samples(&mut next.placement, item);
        match self.commit_candidate(&next) {
            Ok(()) => self.library = next,
            Err(error) if error.replaced || self.persistence.recovery_required() => {
                return Err(Response::err(ErrorCode::Internal, super::persistence::RECOVERY_REQUIRED));
            }
            Err(_) => return Err(Response::err(ErrorCode::Internal, "Cannot save the updated library.")),
        }
        self.prune_reference_bookkeeping();
        // Fingerprint-versioned thumb files and stills prevent stale workers
        // from showing the previous data; cleanup only app-owned UUID caches.
        if self.library.items.iter().find(|item| item.id == old.id).is_some_and(Item::is_external) {
            let _ = thumb::discard_owned(&self.paths, Visibility::Public, old.id);
        }
        self.references.invalidated.remove(&old.id);
        self.engine.forget(old.id);
        let repaired = if passive {
            relevant && self.repair_active_playlist_assignments()
        } else {
            self.repair_playlist_assignments()
        };
        if repaired {
            self.persist_library();
        }
        if relevant || repaired {
            self.restart_rotation();
            self.reapply();
        }
        crate::ui::changed();
        Ok(ok(&json!({"item":old.id.to_string()})))
    }

    pub(super) fn start_make_managed(&mut self, id: &str, consent: bool, reply: oneshot::Sender<Response>) {
        if !consent {
            let _ = reply.send(Response::err(
                ErrorCode::ConsentRequired,
                "Confirm the copy into LiveWall. The original file stays where it is.",
            ));
            return;
        }
        let (old, key) = match self.reference_for_mutation(id) {
            Ok(value) => value,
            Err(response) => {
                let _ = reply.send(response);
                return;
            }
        };
        if !self.references.mutations.insert(old.id) {
            let _ = reply
                .send(Response::err(ErrorCode::Busy, "Another file is still being copied. Wait until it is finished."));
            return;
        }
        let paths = self.paths.clone();
        let policy = self.probe_policy();
        self.handle.spawn(async move {
            let staged = import::stage_managed_copy(paths, old, policy).await;
            post(Event::MakeManagedReady { key, staged, reply });
        });
    }

    pub(super) fn start_relink(&mut self, id: &str, path: String, reply: oneshot::Sender<Response>) {
        let (old, key) = match self.reference_for_mutation(id) {
            Ok(value) => value,
            Err(response) => {
                let _ = reply.send(response);
                return;
            }
        };
        if !self.references.mutations.insert(old.id) {
            let _ = reply
                .send(Response::err(ErrorCode::Busy, "Another file is still being copied. Wait until it is finished."));
            return;
        }
        let paths = self.paths.clone();
        let policy = self.probe_policy();
        self.handle.spawn(async move {
            let staged = StagedReferences::stage(paths, vec![path], policy).await;
            post(Event::RelinkReady { key, staged, reply });
        });
    }

    fn reference_for_mutation(&self, id: &str) -> Result<(Item, ReferenceKey), Response> {
        if let Some(error) = self.media_mutation_guard() {
            return Err(error);
        }
        let id = parse_item(id)?;
        if !self.unlocked && self.library.is_private_id(id) {
            return Err(Response::err(ErrorCode::Locked, LOCKED));
        }
        let old = self
            .library
            .items
            .iter()
            .find(|item| item.id == id)
            .cloned()
            .ok_or_else(|| Response::err(ErrorCode::NotFound, NO_SUCH_ITEM))?;
        let key = ReferenceKey::capture(&old)
            .ok_or_else(|| Response::err(ErrorCode::Invalid, "The file of this wallpaper is already in LiveWall."))?;
        if self.library.is_private(&old) {
            return Err(Response::err(ErrorCode::Invalid, MANAGED_ONLY));
        }
        Ok((old, key))
    }

    fn mutation_target(&self, key: &ReferenceKey) -> Result<Item, Response> {
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        self.library
            .items
            .iter()
            .find(|item| key.matches(item) && !self.library.is_private(item))
            .cloned()
            .ok_or_else(|| Response::err(ErrorCode::Invalid, "Wallpaper changed; try again."))
    }

    pub(super) fn finish_make_managed(
        &mut self,
        key: &ReferenceKey,
        staged: Result<StagedUserImport, ImportError>,
        reply: oneshot::Sender<Response>,
    ) {
        self.references.mutations.remove(&key.id);
        let epoch = self.persistence_epoch();
        let result = (|| -> Result<Response, Response> {
            let old = self.mutation_target(key)?;
            let staged = staged.map_err(ImportError::response)?;
            if !staged.is_single_kind(old.kind) {
                return Err(Response::err(ErrorCode::Media, "Cannot copy this wallpaper type."));
            }
            // Old public reference variants must not outlive a conversion which
            // could subsequently be placed in a private folder.
            thumb::discard_owned(&self.paths, Visibility::Public, old.id)
                .map_err(|_| Response::err(ErrorCode::Internal, "The file could not be copied now. Try again."))?;
            let report = staged
                .publish(&self.paths.wallpapers_dir(), &self.paths.thumbs_dir())
                .map_err(ImportError::response)?;
            let media = single(report, old.kind)?;
            let managed = preserve(media, &old);
            let result = self.commit_reference(&old, managed.clone(), false);
            if result.is_err()
                && !self.storage_busy()
                && self.verify_persistence_owner()
                && self.library.items.iter().any(|item| key.matches(item))
            {
                // The old reference is still authoritative, so remove only the
                // exact new owned UUID output. Never touch the external source.
                super::discard_media(&self.paths, &managed);
            }
            result
        })();
        let _ = reply.send(self.persistence_reply_since(epoch, result.unwrap_or_else(|error| error)));
    }

    pub(super) fn finish_relink(
        &mut self,
        key: &ReferenceKey,
        staged: Result<StagedReferences, ImportError>,
        reply: oneshot::Sender<Response>,
    ) {
        self.references.mutations.remove(&key.id);
        let epoch = self.persistence_epoch();
        let result = (|| -> Result<Response, Response> {
            let old = self.mutation_target(key)?;
            let media = single(
                staged.map_err(ImportError::response)?.publish(&self.paths).map_err(ImportError::response)?,
                old.kind,
            )?;
            self.commit_reference(&old, preserve(media, &old), false)
        })();
        let _ = reply.send(self.persistence_reply_since(epoch, result.unwrap_or_else(|error| error)));
    }

    pub(super) fn finish_reference_import(
        &mut self,
        staged: Result<StagedReferences, ImportError>,
        folder: Option<FolderId>,
    ) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if let Err((code, message)) =
            super::finish_import_destination(&self.library, self.unlocked, folder, Visibility::Public)
        {
            return Response::err(code, message);
        }
        let staged = match staged {
            Ok(staged) => staged,
            Err(error) => return error.response(),
        };
        if staged.item_ids().any(|id| self.library.items.iter().any(|item| item.id == id)) {
            return ImportError::Staging.response();
        }
        let report = match staged.publish(&self.paths) {
            Ok(report) => report,
            Err(error) => return error.response(),
        };
        let added = report.imported.len();
        let items = report
            .imported
            .into_iter()
            .map(|imported| {
                let mut item = imported.item;
                item.folder = folder;
                item
            })
            .collect();
        let epoch = self.persistence_epoch();
        self.add_items(items);
        self.persistence_reply_since(epoch, ok(&AddReport { added, skipped: report.skipped, results: &report.results }))
    }

    pub fn reset_view_properties(&mut self, id: ItemId) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if !self.unlocked && self.library.is_private_id(id) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let Some(item) = self.library.items.iter_mut().find(|item| item.id == id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        item.volume = self.settings.volume;
        item.speed = self.settings.speed;
        item.muted = true;
        item.mode = proto::FillMode::Fill;
        item.modes.clear();
        self.persist_library();
        self.reapply();
        ok(&json!({"item":id}))
    }

    pub fn reset_author_properties(&mut self, id: ItemId) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if !self.unlocked && self.library.is_private_id(id) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let Some(candidate) = self.library.items.iter().find(|item| item.id == id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        let Ok(path) = self.paths.managed_item_path(candidate, self.library.visibility(candidate)) else {
            return Response::err(ErrorCode::Invalid, "The wallpaper file is not where LiveWall keeps it.");
        };
        let Some(item) = self.library.items.iter_mut().find(|item| item.id == id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        if !item.kind.has_settings() || item.is_external() {
            return Response::err(ErrorCode::Invalid, "This wallpaper has no settings of its own");
        }
        let Ok(bundle) = scene::bundle::cover(&path) else {
            return Response::err(ErrorCode::Media, "Cannot read the author properties.");
        };
        self.pending_property_assets.retain(|(item, _), _| *item != id);
        let changed = std::mem::take(&mut item.properties);
        let project = bundle.project;
        for property in &project.properties {
            if let Some(value) = changed.get(&property.name) {
                if property.is_given() {
                    scene::page::discard(&path, value);
                }
                self.engine.set_property(id, &property.name, &property.value);
            }
        }
        self.persist_library();
        self.reapply();
        ok(&json!({"item":id}))
    }

    /// The wallpaper and the moment for the Lock Screen, if the wallpaper is still the one the user saw.
    pub(super) fn lock_assignment(
        &self,
        id: ItemId,
        time: Option<f32>,
        expected_path: Option<&str>,
        expected_modified: Option<SystemTime>,
    ) -> Result<LockAssignment, Response> {
        let private = self.library.is_private_id(id);
        if !self.unlocked && private {
            return Err(Response::err(ErrorCode::Locked, LOCKED));
        }
        let Some(item) = self.library.items.iter().find(|item| item.id == id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        if private {
            return Err(Response::err(ErrorCode::Invalid, "Private wallpapers are never shown on the Lock Screen."));
        }
        if !item.is_playable() || !self.source_path_available(id) {
            return Err(Response::err(ErrorCode::Media, "Wallpaper media is unavailable."));
        }
        if expected_modified.is_none()
            || expected_path != Some(item.path.as_str())
            || std::fs::metadata(&item.path).and_then(|metadata| metadata.modified()).ok() != expected_modified
        {
            return Err(Response::err(ErrorCode::Invalid, "Wallpaper changed; choose the frame again."));
        }
        let time = time.unwrap_or_else(|| normalized_sample_time(item.kind, item.duration, item.still_time));
        let time = checked_lock_time(item, time).map_err(|error| Response::err(ErrorCode::Invalid, error))?;
        Ok(LockAssignment { item: id, time })
    }

    /// Shows a wallpaper on the Lock Screen. Without one it follows the desktop.
    pub fn set_lock_screen(
        &mut self,
        id: Option<ItemId>,
        time: Option<f32>,
        expected_path: Option<&str>,
        expected_modified: Option<SystemTime>,
    ) -> Response {
        if let Some(error) = self.staging_forbidden().or_else(|| self.storage_guard()) {
            return error;
        }
        let lock = id.map(|id| self.lock_assignment(id, time, expected_path, expected_modified)).transpose();
        match lock {
            Ok(lock) => self.save_lock_screen(lock),
            Err(response) => response,
        }
    }

    pub fn lock_image_revision(&self) -> (Option<LockAssignment>, u64, Option<crate::model::MediaRoot>) {
        (self.library.lock_screen(), self.unlock_epoch, self.library.media_root.clone())
    }

    pub fn lock_image_pending(&self) -> bool {
        self.references.lock_intent.is_some()
    }

    pub(super) fn invalidate_lock_image_intent(&mut self) {
        self.references.lock_intent = None;
    }

    fn source_access_open(&self) -> bool {
        self.verify_staging_paths() && !self.storage_busy()
    }

    pub fn source_path_available(&self, id: ItemId) -> bool {
        self.source_access_open()
            && self
                .library
                .items
                .iter()
                .find(|item| item.id == id)
                .is_some_and(|item| self.current_item_source_available(item))
    }

    // Only the already borrowed live row from this App can bypass the linear
    // UUID lookup. All other authorization and physical checks run afresh.
    pub(crate) fn source_path_available_at(&self, position: usize, item: &Item) -> bool {
        self.source_access_open()
            && self.library.same_item_at(position, item).is_some_and(|item| self.current_item_source_available(item))
    }

    fn current_item_source_available(&self, item: &Item) -> bool {
        if self.is_staging() && (item.is_external() || item.kind != ItemKind::Image || self.library.is_private(item)) {
            return false;
        }
        if item.availability == Availability::Unavailable || (!self.unlocked && self.library.is_private(item)) {
            return false;
        }
        if item.is_external() {
            return item.availability == Availability::Available
                && item.kind.supports_reference()
                && item
                    .source_fingerprint()
                    .is_some_and(|expected| import::reference_matches(Path::new(&item.path), expected));
        }
        self.paths.managed_item_path(item, self.library.visibility(item)).is_ok()
    }

    pub fn import_lock_image(&mut self, path: String) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.media_mutation_guard() {
            return error;
        }
        if import::kind_for(Path::new(&path).extension().and_then(std::ffi::OsStr::to_str).unwrap_or(""))
            != Some(ItemKind::Image)
        {
            return Response::err(ErrorCode::Invalid, "Choose a supported still image.");
        }
        if self.references.lock_intent.is_some() {
            return Response::err(ErrorCode::Busy, "A Lock Screen image is already being imported.");
        }
        let token = Uuid::new_v4();
        self.references.lock_intent = Some(token);
        crate::ui::changed();
        let expected = self.library.placement.lock;
        let epoch = self.unlock_epoch;
        self.pending_imports += 1;
        let paths = self.paths.clone();
        let policy = self.probe_policy();
        self.handle.spawn(async move {
            let staged = StagedUserImport::stage(paths, vec![path], policy).await;
            post(Event::LockImageReady { token, expected, epoch, staged });
        });
        ok(&json!({"copying":true}))
    }

    pub(super) fn finish_lock_image(
        &mut self,
        token: Uuid,
        expected: Option<LockAssignment>,
        epoch: u64,
        staged: Result<StagedUserImport, ImportError>,
    ) {
        self.pending_imports = self.pending_imports.saturating_sub(1);
        crate::ui::changed();
        if self.references.lock_intent != Some(token) {
            return;
        }
        self.references.lock_intent = None;
        let result = (|| -> Result<(), Response> {
            if self.storage_guard().is_some() || self.library.placement.lock != expected || self.unlock_epoch != epoch {
                return Err(Response::err(ErrorCode::Invalid, "Lock Screen selection changed; import canceled."));
            }
            let staged = staged.map_err(ImportError::response)?;
            if !staged.is_single_kind(ItemKind::Image) {
                return Err(Response::err(ErrorCode::Media, "Choose a supported still image."));
            }
            if staged.item_ids().any(|id| self.library.items.iter().any(|item| item.id == id)) {
                return Err(Response::err(ErrorCode::Internal, "Cannot save imported image."));
            }
            let report = staged
                .publish(&self.paths.wallpapers_dir(), &self.paths.thumbs_dir())
                .map_err(ImportError::response)?;
            let media = single(report, ItemKind::Image)?;
            let id = media.id;
            let mut next = self.library.clone();
            next.items.push(media.clone());
            next.placement.lock = Some(LockAssignment { item: id, time: 0.0 });
            match self.commit_candidate(&next) {
                Ok(()) => {
                    self.library = next;
                    self.show_lock_screen();
                    Ok(())
                }
                Err(error) if error.replaced || self.persistence.recovery_required() => {
                    Err(Response::err(ErrorCode::Internal, super::persistence::RECOVERY_REQUIRED))
                }
                Err(_) => {
                    if self.verify_persistence_owner() {
                        super::discard_media(&self.paths, &media);
                    }
                    Err(Response::err(ErrorCode::Internal, "Cannot save the imported image."))
                }
            }
        })();
        if let Err(response) = result
            && let ResponseBody::Err(error) = response.body
        {
            crate::ui::file_failed(&error.message);
        }
    }
}

use serde_json::json;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(id: ItemId) -> ReferenceKey {
        ReferenceKey {
            id,
            path: format!("/synthetic/{id}.png"),
            fingerprint: SourceFingerprint {
                identity: crate::model::SourceIdentity { volume: None, device: 1, inode: 2, birth: None },
                size: 12,
                modified: crate::model::FileTime { seconds: 100, nanoseconds: 0 },
            },
            attempt: Uuid::new_v4(),
        }
    }

    #[test]
    fn no_references_means_no_desktop_query_or_periodic_timer() {
        let mut library = crate::model::Library::default();
        assert!(passive_demand(&library, || panic!("idle desktops were queried")).is_none());
        let managed: Item = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(), "kind":"image", "path":"/unused/file.png", "title":"managed",
            "added_at":"1970-01-01T00:00:00Z"
        }))
        .unwrap();
        library.items.push(managed);
        assert!(passive_demand(&library, || panic!("managed media scheduled a reference check")).is_none());
    }

    #[test]
    fn unchanged_completion_has_no_model_reconcile_and_duplicate_never_steals_new_permit() {
        let mut work = ReferenceWork::default();
        let id = Uuid::new_v4();
        let old = test_key(id);
        let next = test_key(id);
        assert!(work.admit_check(&old));
        assert!(!work.admit_check(&next));
        assert!(work.settle_check(&old, true));
        let cooldown = work.checked.borrow()[&id];
        assert_eq!(
            work.observe_availability(id, Availability::Available, Availability::Available),
            ObservationChange::Unchanged
        );
        assert!(!work.reconcile_queued && work.reconcile.is_empty() && work.invalidated.is_empty());
        assert!(work.admit_check(&next));
        assert!(!work.owns_check(&old));
        assert!(!work.settle_check(&old, false));
        assert!(work.owns_check(&next));
        assert_eq!(work.checked.borrow()[&id], cooldown);
        assert!(work.settle_check(&next, true));
        assert_eq!(
            work.observe_availability(id, Availability::Available, Availability::Unavailable),
            ObservationChange::Schedule
        );
        assert_eq!(
            work.observe_availability(id, Availability::Unavailable, Availability::Unavailable),
            ObservationChange::Unchanged
        );
        assert_eq!(
            work.observe_availability(id, Availability::Unavailable, Availability::Available),
            ObservationChange::Coalesced
        );
        assert_eq!(work.take_reconcile(), HashSet::from([id]));
        assert!(work.invalidated.is_empty());
    }

    #[test]
    fn fair_reference_batches_advance_each_active_origin_and_drop_dormant_offsets() {
        let global_ids: Vec<_> = (1..=48).map(Uuid::from_u128).collect();
        let other_ids: Vec<_> = (100..=147).map(Uuid::from_u128).collect();
        let list = ReferenceScanOrigin::Playlist(Uuid::from_u128(99));
        let mut groups = BTreeMap::from([(ReferenceScanOrigin::Global, global_ids.clone()), (list, other_ids.clone())]);
        let mut offsets = BTreeMap::new();
        let mut origin_cursor = 0;
        let mut seen = HashSet::new();
        for _ in 0..6 {
            let batch = reference_scan_batch(&groups, &mut offsets, &mut origin_cursor, MAX_PENDING);
            assert_eq!(batch.len(), MAX_PENDING);
            assert_eq!(batch.iter().filter(|id| global_ids.contains(id)).count(), 8);
            assert_eq!(batch.iter().filter(|id| other_ids.contains(id)).count(), 8);
            seen.extend(batch);
        }
        assert_eq!(seen.len(), global_ids.len() + other_ids.len());
        groups.remove(&list);
        let _ = reference_scan_batch(&groups, &mut offsets, &mut origin_cursor, MAX_PENDING);
        assert!(!offsets.contains_key(&list));
    }

    #[test]
    fn one_remaining_permit_rotates_the_starting_origin() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let groups = BTreeMap::from([
            (ReferenceScanOrigin::Global, vec![a]),
            (ReferenceScanOrigin::Playlist(a), vec![b]),
            (ReferenceScanOrigin::Playlist(b), vec![c]),
        ]);
        let mut offsets = BTreeMap::new();
        let mut origin_cursor = 0;
        let seen: Vec<_> =
            (0..6).flat_map(|_| reference_scan_batch(&groups, &mut offsets, &mut origin_cursor, 1)).collect();
        assert_eq!(seen, [a, b, c, a, b, c]);
    }

    #[test]
    fn bounded_candidates_do_not_starve_later_unknown_references() {
        let ids: Vec<_> = (1..=34).map(Uuid::from_u128).collect();
        let mut states: HashMap<_, _> = ids.iter().copied().map(|id| (id, Availability::Unavailable)).collect();
        states.insert(ids[20], Availability::Unknown);
        let first = bounded_candidates(&ids, &states, 0);
        assert_eq!(first.len(), MAX_PENDING);
        assert_eq!(first[0], ids[20]);
        states.insert(ids[20], Availability::Unavailable);
        assert_ne!(bounded_candidates(&ids, &states, 0), bounded_candidates(&ids, &states, 16));
    }

    #[test]
    fn persisted_unknown_reference_cannot_promote_a_managed_private_alias() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::at(dir.path().join("data"));
        paths.ensure().unwrap();
        let original = dir.path().join("original.png");
        std::fs::write(&original, b"synthetic bytes").unwrap();
        let snapshot = import::capture_reference(&paths, &original).unwrap();
        let id = Uuid::new_v4();
        let protected = paths.dir_for(crate::paths::DirKind::Wallpapers, Visibility::Private).join(format!("{id}.png"));
        std::fs::rename(original, &protected).unwrap();
        let protected = protected.canonicalize().unwrap();
        let forged:Item=serde_json::from_value(json!({"id":id,"kind":"image","path":protected,"title":"fixture","added_at":"2024-01-01T00:00:00Z","storage":{"kind":"external-reference","fingerprint":snapshot.fingerprint}})).unwrap();
        assert_eq!(forged.availability, Availability::Unknown);
        assert!(import::reference_matches(Path::new(&forged.path), forged.source_fingerprint().unwrap()));
        assert!(!reference_source_valid(&paths, &forged));
        assert_eq!(std::fs::read(protected).unwrap(), b"synthetic bytes");
    }

    #[test]
    fn a_copy_that_was_locked_like_its_original_is_freed_at_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("data"));
        paths.ensure().unwrap();
        let id = Uuid::new_v4();
        let file = paths.wallpapers_dir().join(format!("{id}.png"));
        std::fs::write(&file, b"picture").unwrap();
        let item: Item = serde_json::from_value(json!({
            "id": id, "kind": "image", "path": file, "title": "fixture", "added_at": "2024-01-01T00:00:00Z"
        }))
        .unwrap();
        assert!(std::process::Command::new("/usr/bin/chflags").arg("uchg").arg(&file).status().unwrap().success());
        assert!(std::fs::remove_file(&file).is_err());
        assert_eq!(owned_availability(&paths, &item, Visibility::Private), Availability::Unavailable);
        assert!(std::fs::remove_file(&file).is_err(), "a file in another place is not touched");
        assert_eq!(owned_availability(&paths, &item, Visibility::Public), Availability::Available);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(owned_availability(&paths, &item, Visibility::Public), Availability::Unavailable);
    }

    #[test]
    fn a_disk_that_is_back_brings_only_its_own_missing_wallpapers() {
        let mut library = Library::default();
        let mut add = |path: &str, availability: Availability, linked: bool| {
            let mut item: Item = serde_json::from_value(json!({
                "id": Uuid::new_v4(), "kind": "image", "path": path, "title": "fixture", "added_at": "2024-01-01T00:00:00Z"
            }))
            .unwrap();
            if linked {
                let fingerprint = test_key(item.id).fingerprint;
                item.storage = crate::model::MediaStorage::ExternalReference { fingerprint };
            }
            item.availability = availability;
            library.items.push(item);
            return library.items.last().map(|item| item.id).unwrap();
        };
        let lost = add("/Volumes/Films/LiveWall Media/Wallpapers/1.png", Availability::Unavailable, false);
        add("/Volumes/Films/LiveWall Media/Wallpapers/2.png", Availability::Available, false);
        add("/Volumes/Films 2/LiveWall Media/Wallpapers/3.png", Availability::Unavailable, false);
        add("/Volumes/Films/linked.png", Availability::Unavailable, true);
        assert_eq!(missing_on(&library, Path::new("/Volumes/Films")), [lost]);
        assert!(missing_on(&library, Path::new("/Volumes/Backup")).is_empty());
    }

    #[test]
    fn removed_reference_churn_prunes_state_and_late_workers_release_only_actual_permits() {
        let mut work = ReferenceWork::default();
        let ids: Vec<_> = (1..=1024).map(Uuid::from_u128).collect();
        for id in &ids {
            work.checked.borrow_mut().insert(*id, Instant::now());
            work.invalidated.insert(*id);
            work.queue_reconcile(*id);
        }
        let keys: Vec<_> = ids.iter().copied().take(MAX_PENDING).map(test_key).collect();
        for key in &keys {
            assert!(work.admit_check(key));
        }
        work.prune(&crate::model::Library::default());
        assert!(work.checked.borrow().is_empty() && work.invalidated.is_empty() && work.reconcile.is_empty());
        assert_eq!(work.pending.borrow().len(), MAX_PENDING);
        for key in &keys {
            assert!(work.settle_check(key, false));
        }
        assert!(work.pending.borrow().is_empty() && work.checked.borrow().is_empty());
        assert!(work.take_reconcile().is_empty());
        let id = Uuid::new_v4();
        assert!(work.queue_reconcile(id));
        assert!(!work.queue_reconcile(id));
        assert_eq!(work.take_reconcile(), HashSet::from([id]));
        assert!(work.queue_reconcile(id));
    }

    #[test]
    fn selected_then_unknown_viewport_sources_never_starve_behind_known_rows() {
        let ids: Vec<_> = (1..=48).map(Uuid::from_u128).collect();
        let mut states: HashMap<_, _> = ids.iter().copied().map(|id| (id, Availability::Available)).collect();
        for id in &ids[20..] {
            states.insert(*id, Availability::Unknown);
        }
        let first = prioritized_checks(&ids, &states, MAX_PENDING);
        assert_eq!(first[0], ids[0]);
        assert_eq!(&first[1..MAX_PENDING], &ids[20..20 + MAX_PENDING - 1]);
        for id in &first[..MAX_PENDING] {
            states.remove(id);
        }
        let tail = prioritized_checks(&ids, &states, MAX_PENDING);
        assert_eq!(&tail[..13], &ids[35..48]);
        // Deleted/completed IDs cannot occupy a candidate with absent state.
        assert!(!tail.contains(&ids[0]));
        let mut doubled = ids.clone();
        doubled.extend(ids.iter().copied());
        assert_eq!(prioritized_checks(&doubled, &states, MAX_PENDING), tail);
    }

    #[test]
    fn a_5000_item_playlist_only_builds_the_worklist_that_can_start() {
        let ids: Vec<_> = (1..=5_000_u128).map(Uuid::from_u128).collect();
        let mut states: HashMap<_, _> = ids.iter().copied().map(|id| (id, Availability::Available)).collect();
        states.insert(ids[4_999], Availability::Unknown);
        assert!(prioritized_checks(&ids, &states, 0).is_empty());
        assert_eq!(prioritized_checks(&ids, &states, 1), [ids[0]]);
        assert_eq!(prioritized_checks(&ids, &states, 2), [ids[0], ids[4_999]]);
        let batch = prioritized_checks(&ids, &states, MAX_PENDING);
        assert_eq!(batch.len(), MAX_PENDING);
        assert_eq!(&batch[2..], &ids[1..MAX_PENDING - 1]);
    }

    #[test]
    fn shorter_relinked_media_resets_only_out_of_range_saved_samples() {
        let mut old:Item=serde_json::from_value(json!({"id":Uuid::new_v4(),"kind":"video","path":"/old","title":"Mine","added_at":"2024-01-01T00:00:00Z","duration":20.0,"still_time":12.0})).unwrap();
        let mut new = old.clone();
        new.duration = 5.0;
        let updated = preserve(new.clone(), &old);
        assert_eq!(updated.still_time.to_bits(), 0.0_f32.to_bits());
        let mut placement = crate::model::Placement {
            lock: Some(LockAssignment { item: old.id, time: 19.0 }),
            shortcut_lock_back: Some(LockAssignment { item: old.id, time: 2.0 }),
            ..Default::default()
        };
        normalize_assignment_samples(&mut placement, &updated);
        assert_eq!(placement.lock.unwrap().time.to_bits(), 0.0_f32.to_bits());
        assert_eq!(placement.shortcut_lock_back.unwrap().time.to_bits(), 2.0_f32.to_bits());
        old.still_time = 3.0;
        assert_eq!(preserve(new, &old).still_time.to_bits(), 3.0_f32.to_bits());
        assert_eq!(normalized_sample_time(ItemKind::Gif, 3.0, 3.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(normalized_sample_time(ItemKind::Gif, 3.0, 1.0).to_bits(), 1.0_f32.to_bits());
        assert_eq!(normalized_sample_time(ItemKind::Image, 0.0, 2.0).to_bits(), 0.0_f32.to_bits());
    }

    #[test]
    fn external_replacement_preserves_uuid_and_user_options() {
        let mut old: Item = serde_json::from_value(
            json!({"id":Uuid::new_v4(),"kind":"image","path":"/old","title":"Mine","added_at":"2024-01-01T00:00:00Z"}),
        )
        .unwrap();
        old.volume = 0.25;
        old.speed = 1.5;
        old.mode = proto::FillMode::Fit;
        old.still_time = 2.0;
        let mut new = old.clone();
        new.id = Uuid::new_v4();
        new.path = "/new".into();
        new.width = 300;
        new.title = "new".into();
        let result = preserve(new, &old);
        assert_eq!(result.id, old.id);
        assert_eq!(result.title, old.title);
        assert_eq!(result.volume.to_bits(), old.volume.to_bits());
        assert_eq!(result.mode, old.mode);
        assert_eq!(result.path, "/new");
        assert_eq!(result.width, 300);
    }
}

#[cfg(test)]
#[path = "reference_stress.rs"]
mod reference_stress;

#[cfg(test)]
#[path = "reference_lock_stress.rs"]
mod reference_lock_stress;
