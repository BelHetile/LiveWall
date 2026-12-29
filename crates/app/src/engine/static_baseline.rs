//! Explicit, dedicated static default-Screen takeover. Never used by normal
//! desktop/playlist/Lock assignment, startup or ordinary Quit.
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::engine::{
    artifacts::{LeaseTarget, Store},
    source::Source,
};
use crate::model::{Item, ItemId, ItemKind};
use crate::paths::{Paths, Visibility};
use crate::platform::default_screen::{self as native, Invocation, Snapshot, SourceProof, Stamp};

const PLAN_TTL: Duration = Duration::from_mins(2);
const VERIFY_WINDOW: Duration = Duration::from_secs(4);
const MATCHES: u8 = 3;
const VERSION: u8 = 1;

const UNAVAILABLE: &str = "The dedicated static screen route is unavailable in this session.";
const REVIEW: &str = "Review and confirm the exact current static screen.";
const REQUESTED: &str = "Waiting for macOS to confirm the static screen.";
const RESTORING: &str = "Waiting for macOS to confirm the original screen.";
const UNRESOLVED: &str = "The static screen lease is unresolved. Restore only after verification.";

fn refused() -> io::Error {
    io::Error::other("The exact static screen authority could not be verified.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum StaticBaselinePhase {
    Unsupported,
    Idle,
    Prepared,
    Requested,
    Active,
    Restoring,
    Unresolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct StaticBaselineStatus {
    pub phase: StaticBaselinePhase,
    pub reason: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Stage {
    Requested,
    Active { observed: Snapshot },
    Restoring { observed: Snapshot },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    v: u8,
    item: ItemId,
    revision: Uuid,
    original: Snapshot,
    target: SourceProof,
    stage: Stage,
}

impl Record {
    fn valid(&self) -> bool {
        self.v == VERSION
            && !self.item.is_nil()
            && !self.revision.is_nil()
            && self.original.valid()
            && self.target.valid()
            && self.original.source.path() != self.target.path()
            && match &self.stage {
                Stage::Requested => true,
                Stage::Active { observed } | Stage::Restoring { observed } => {
                    observed.target_matches(&self.original, &self.target)
                }
            }
    }
    fn lease(&self) -> LeaseTarget {
        LeaseTarget::native_default(&self.original.authority)
    }
    fn expected(&self) -> (&SourceProof, bool) {
        match self.stage {
            Stage::Restoring { .. } => (&self.original.source, true),
            _ => (&self.target, false),
        }
    }
}

struct Plan {
    token: Uuid,
    created: Instant,
    item: ItemId,
    original: Snapshot,
    target: SourceProof,
}

impl Plan {
    fn usable(&self, item: ItemId, token: Uuid, now: Instant) -> bool {
        self.item == item
            && self.token == token
            && now.checked_duration_since(self.created).is_some_and(|age| age <= PLAN_TTL)
    }
}

struct Watch {
    started: Instant,
    last: Option<Snapshot>,
    matches: u8,
}
impl Watch {
    fn new() -> Self {
        Self { started: Instant::now(), last: None, matches: 0 }
    }
    fn observe(&mut self, snapshot: Snapshot) -> bool {
        self.matches = if self.last.as_ref() == Some(&snapshot) { self.matches.saturating_add(1) } else { 1 };
        self.last = Some(snapshot);
        self.matches >= MATCHES
    }
    fn missed(&mut self) {
        self.last = None;
        self.matches = 0;
    }
}

pub(super) struct StaticLane {
    plan: Option<Plan>,
    record: Option<Record>,
    watch: Option<Watch>,
    blocked: bool,
    uncertain: bool,
    inert: bool,
}

// The current original is external, not another owned/marked media root.
// This metadata-only guard runs after peek and before every source content
// read, including restoration, and again after the bounded proof.
fn original_stamp(paths: &Paths, path: &str) -> Option<Stamp> {
    let named = Path::new(path);
    if named.starts_with(paths.control_dir()) || crate::import::validate_external_asset(paths, named).is_err() {
        return None;
    }
    let stamp = Stamp::capture(path)?;
    if crate::import::validate_external_asset(paths, named).is_err() {
        return None;
    }
    Some(stamp)
}

fn target_source(paths: &Paths, item: &Item) -> Option<Source> {
    if item.kind != ItemKind::Image || item.is_external() {
        return None;
    }
    Source::capture(paths, item, Visibility::Public).filter(|source| !source.external)
}

fn exact_record(store: &Store, record: &Record) -> bool {
    // Semantic snapshot equality intentionally ignores archive ordering,
    // but durable pending proof must preserve the exact archived original.
    let Ok(Some(durable)) = store.load_static::<Record>() else { return false };
    durable.valid()
        && serde_json::to_value(&durable).ok().zip(serde_json::to_value(record).ok()).is_some_and(|(a, b)| a == b)
}

fn exact_pending(store: &Store, record: &Record) -> bool {
    let (expected, restoring) = record.expected();
    exact_record(store, record)
        && store
            .exact_default_pending(
                &record.lease(),
                record.revision,
                expected.path(),
                (!restoring).then_some(expected.path()),
            )
            .unwrap_or(false)
}

fn same_paths(store: &Store, paths: &Paths) -> bool {
    store.paths().control_dir() == paths.control_dir()
        && store.paths().media_root() == paths.media_root()
        && crate::paths::verify_production_control_root(paths.control_dir()).is_ok()
}

impl StaticLane {
    pub(super) fn new(store: Option<&Store>, inert: bool) -> Self {
        let mut lane = Self { plan: None, record: None, watch: None, blocked: false, uncertain: false, inert };
        // Startup only reads the durable owner proof. Never take over, verify
        // actual wallpaper, or restore from an earlier process automatically.
        if !inert && let Some(store) = store {
            match (store.load_static::<Record>(), store.has_default_debt()) {
                (Ok(Some(record)), Ok(_)) if record.valid() => {
                    lane.record = Some(record);
                    lane.uncertain = true;
                }
                (Ok(None), Ok(false)) => {}
                _ => lane.blocked = true,
            }
        }
        lane
    }

    fn available(&self) -> bool {
        !self.inert && native::allowed()
    }

    pub(super) fn status(&self) -> StaticBaselineStatus {
        let (phase, reason) = if self.blocked || self.record.is_some() && (self.uncertain || !self.available()) {
            (StaticBaselinePhase::Unresolved, Some(UNRESOLVED))
        } else if let Some(record) = &self.record {
            match record.stage {
                Stage::Requested => (StaticBaselinePhase::Requested, Some(REQUESTED)),
                Stage::Active { .. } => (StaticBaselinePhase::Active, None),
                Stage::Restoring { .. } => (StaticBaselinePhase::Restoring, Some(RESTORING)),
            }
        } else if !self.available() {
            (StaticBaselinePhase::Unsupported, Some(UNAVAILABLE))
        } else if self.plan.as_ref().is_some_and(|plan| plan.created.elapsed() <= PLAN_TTL) {
            (StaticBaselinePhase::Prepared, Some(REVIEW))
        } else {
            (StaticBaselinePhase::Idle, None)
        };
        StaticBaselineStatus { phase, reason }
    }

    pub(super) fn held(&self) -> bool {
        self.blocked || self.record.is_some()
    }
    pub(super) fn blocks_item(&self, item: ItemId) -> bool {
        self.blocked || self.record.as_ref().is_some_and(|record| record.item == item)
    }
    pub(super) fn revision(&self) -> Option<Uuid> {
        self.record.as_ref().map(|record| record.revision)
    }
    pub(super) fn needs_tick(&self) -> bool {
        self.watch.is_some()
    }
    pub(super) fn clear_plan(&mut self) {
        self.plan = None;
    }
    pub(super) fn authority_changed(&mut self) {
        self.clear_plan();
        self.watch = None;
        if self.record.is_some() {
            self.uncertain = true;
        }
    }

    pub(super) fn plan(
        &mut self,
        mtm: MainThreadMarker,
        store: &Store,
        item: &Item,
        paths: &Paths,
    ) -> io::Result<Uuid> {
        self.clear_plan();
        if !self.available() || self.held() || !same_paths(store, paths) || !store.static_admission()? {
            return Err(refused());
        }
        let source = target_source(paths, item).ok_or_else(refused)?;
        let target_path = source.path_str().ok_or_else(refused)?;
        let target_stamp = Stamp::capture(target_path).ok_or_else(refused)?;
        // No original source bytes are opened by the initial native peek.
        let peek = native::peek(mtm).ok_or_else(refused)?;
        let origin_stamp = original_stamp(paths, &peek.path).ok_or_else(refused)?;
        let original = native::observe(mtm, &origin_stamp, true).ok_or_else(refused)?;
        if original.authority != peek.authority
            || original.source.path() == target_path
            || !origin_stamp.current()
            || original_stamp(paths, original.source.path()).as_ref() != Some(&origin_stamp)
        {
            return Err(refused());
        }
        let target = native::prove(&target_stamp, false).ok_or_else(refused)?;
        if !source.current() || !original.source.stamp.current() {
            return Err(refused());
        }
        let token = Uuid::new_v4();
        self.plan = Some(Plan { token, created: Instant::now(), item: item.id, original, target });
        Ok(token)
    }

    fn save(&mut self, store: &Store, record: Record) -> io::Result<()> {
        if !record.valid() {
            self.blocked = true;
            return Err(refused());
        }
        if let Err(error) = store.save_static(&record) {
            self.blocked = true;
            return Err(error);
        }
        self.record = Some(record);
        Ok(())
    }

    /// Local known no-call abort. A durable unknown/superseded native call
    /// is never treated as such. Ledger confirmation/absence is affirmative.
    fn no_initial_call(&mut self, store: &Store, record: &Record, lease_begun: bool) {
        let aborted = (!lease_begun && store.has_default_debt().is_ok_and(|debt| !debt))
            || store.abort_default_not_called(&record.lease(), record.revision).unwrap_or(false);
        if aborted
            && store.has_default_debt().is_ok_and(|debt| !debt)
            && exact_record(store, record)
            && store.clear_static(record).is_ok()
        {
            self.record = None;
            self.uncertain = false;
        } else {
            self.uncertain = true;
        }
    }

    pub(super) fn apply(
        &mut self,
        mtm: MainThreadMarker,
        store: &Store,
        item: &Item,
        token: Uuid,
        paths: &Paths,
    ) -> io::Result<()> {
        let plan = self.plan.take().ok_or_else(refused)?;
        if !self.available()
            || self.held()
            || !plan.usable(item.id, token, Instant::now())
            || !same_paths(store, paths)
            || !store.static_admission()?
        {
            return Err(refused());
        }
        let source = target_source(paths, item).ok_or_else(refused)?;
        if source.path_str() != Some(plan.target.path()) || !plan.target.stamp.current() || !source.current() {
            return Err(refused());
        }
        let origin_stamp = original_stamp(paths, plan.original.source.path())
            .filter(|stamp| stamp == &plan.original.source.stamp)
            .ok_or_else(refused)?;
        let actual = native::observe(mtm, &origin_stamp, true).ok_or_else(refused)?;
        if actual != plan.original
            || native::prove(&plan.target.stamp, false).as_ref() != Some(&plan.target)
            || !source.current()
        {
            return Err(refused());
        }
        // The item is an exact public owned managed static media file. Its
        // durable artifact identity is registered before the target lease.
        store.record(item, &source, Visibility::Public, &source.path, None, true)?;
        if !store.static_target_public(plan.target.path())? {
            return Err(refused());
        }
        let record = Record {
            v: VERSION,
            item: item.id,
            revision: Uuid::new_v4(),
            original: plan.original,
            target: plan.target,
            stage: Stage::Requested,
        };
        self.save(store, record.clone())?;
        if let Err(error) = store.begin(
            record.lease(),
            record.revision,
            Some(record.target.path().to_owned()),
            Some(record.target.path().to_owned()),
        ) {
            self.no_initial_call(store, &record, false);
            return Err(error);
        }
        // A failed/missing durable pending proof cannot authorize a setter
        // or removal of a potentially replaced journal, even if this process
        // knows it has not yet called macOS.
        if !exact_pending(store, &record) {
            self.blocked = true;
            self.uncertain = true;
            return Err(refused());
        }
        // Recheck protected roots and exact accepted managed ownership after
        // durable publication and immediately before the final native guard.
        let guards = original_stamp(paths, record.original.source.path()).as_ref()
            == Some(&record.original.source.stamp)
            && source.current()
            && store.static_target_public(record.target.path()).unwrap_or(false);
        let invocation = if guards {
            native::invoke(mtm, &actual, &record.target, &record.original, false)
        } else {
            Invocation::NotCalled
        };
        if invocation == Invocation::NotCalled {
            self.no_initial_call(store, &record, true);
            return Err(refused());
        }
        self.watch = Some(Watch::new());
        self.uncertain = false;
        Ok(())
    }

    pub(super) fn restore(&mut self, mtm: MainThreadMarker, store: &Store) -> io::Result<()> {
        self.clear_plan();
        if !self.available() || self.blocked || !same_paths(store, store.paths()) {
            return Err(refused());
        }
        let Some(record) = self.record.clone() else {
            return if store.has_default_debt()? { Err(refused()) } else { Ok(()) };
        };
        if !exact_record(store, &record) {
            self.blocked = true;
            self.uncertain = true;
            return Err(refused());
        }
        let Stage::Active { observed } = &record.stage else {
            // Explicit Restore may request a readback-only resolution of
            // the stored pending generation. Never supersede it with a new
            // native setter; the user can Restore after Active is verified.
            if self.watch.is_none() {
                self.watch = Some(Watch::new());
                self.uncertain = false;
            }
            return Ok(());
        };
        if !store.confirmed(&record.lease(), record.target.path())
            || !store.static_target_public(record.target.path()).unwrap_or(false)
        {
            self.uncertain = true;
            return Err(refused());
        }
        let Some(origin_stamp) = original_stamp(store.paths(), record.original.source.path())
            .filter(|stamp| stamp == &record.original.source.stamp)
        else {
            self.uncertain = true;
            return Err(refused());
        };
        let Some(actual) = native::observe(mtm, &record.target.stamp, false) else {
            self.uncertain = true;
            return Err(refused());
        };
        if &actual != observed || native::prove(&origin_stamp, true).as_ref() != Some(&record.original.source) {
            self.uncertain = true;
            return Err(refused());
        }
        let mut pending = record.clone();
        pending.revision = Uuid::new_v4();
        pending.stage = Stage::Restoring { observed: actual.clone() };
        self.save(store, pending.clone())?;
        if let Err(error) =
            store.begin(pending.lease(), pending.revision, None, Some(record.original.source.path().to_owned()))
        {
            // No setter was called. A partially durable exact pending can
            // be aborted, but only preserve/revert the confirmed predecessor.
            let known = store.confirmed(&record.lease(), record.target.path())
                || store.abort_default_not_called(&pending.lease(), pending.revision).unwrap_or(false);
            if known && store.confirmed(&record.lease(), record.target.path()) {
                let mut active = record;
                active.revision = pending.revision;
                let _ = self.save(store, active);
            }
            self.uncertain = true;
            return Err(error);
        }
        if !exact_pending(store, &pending) {
            self.blocked = true;
            self.uncertain = true;
            return Err(refused());
        }
        let guards = original_stamp(store.paths(), record.original.source.path()).as_ref()
            == Some(&record.original.source.stamp)
            && store.static_target_public(record.target.path()).unwrap_or(false);
        let invoked = if guards {
            native::invoke(mtm, &actual, &record.original.source, &record.original, true)
        } else {
            Invocation::NotCalled
        };
        if invoked == Invocation::NotCalled {
            if store.abort_default_not_called(&pending.lease(), pending.revision).unwrap_or(false) {
                let mut active = record;
                active.revision = pending.revision;
                let _ = self.save(store, active);
            }
            self.uncertain = true;
            return Err(refused());
        }
        self.watch = Some(Watch::new());
        self.uncertain = false;
        Ok(())
    }

    pub(super) fn verify_tick(&mut self, mtm: MainThreadMarker, store: &Store) {
        if !self.available() {
            self.authority_changed();
            return;
        }
        let Some(record) = self.record.clone() else {
            self.watch = None;
            return;
        };
        let Some(watch) = self.watch.as_mut() else { return };
        if !exact_record(store, &record) {
            self.blocked = true;
            self.watch = None;
            self.uncertain = true;
            return;
        }
        if watch.started.elapsed() >= VERIFY_WINDOW {
            self.watch = None;
            self.uncertain = true;
            return;
        }
        let (expected, restoring) = record.expected();
        let safe = if restoring {
            original_stamp(store.paths(), expected.path()).as_ref() == Some(&expected.stamp)
        } else {
            store.static_target_public(expected.path()).unwrap_or(false) && expected.stamp.current()
        };
        if !safe {
            self.watch = None;
            self.uncertain = true;
            return;
        }
        let observed = native::observe(mtm, &expected.stamp, restoring);
        if watch.started.elapsed() >= VERIFY_WINDOW {
            self.watch = None;
            self.uncertain = true;
            return;
        }
        if !exact_record(store, &record) {
            self.blocked = true;
            self.watch = None;
            self.uncertain = true;
            return;
        }
        let Some(observed) = observed.filter(|observed| {
            if restoring { observed == &record.original } else { observed.target_matches(&record.original, expected) }
        }) else {
            watch.missed();
            return;
        };
        if !watch.observe(observed.clone()) {
            return;
        }
        // The exact epoch and latest pending generation—not a generic URL—
        // are required to release the predecessor. An earlier crash may
        // have already committed the affirmative ledger observation.
        let settled = store.confirm_default(&record.lease(), record.revision, &observed, expected).unwrap_or(false)
            || if restoring {
                store.has_default_debt().is_ok_and(|debt| !debt)
            } else {
                store.confirmed(&record.lease(), expected.path())
            };
        self.watch = None;
        if !settled {
            self.uncertain = true;
            return;
        }
        if restoring {
            if store.clear_static(&record).is_ok() {
                self.record = None;
                self.uncertain = false;
            } else {
                self.uncertain = true;
            }
        } else {
            let mut active = record;
            active.stage = Stage::Active { observed };
            self.uncertain = self.save(store, active).is_err();
        }
    }
}

#[cfg(test)]
#[path = "static_lane_tests.rs"]
mod static_lane_tests;
