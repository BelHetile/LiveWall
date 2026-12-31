use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_foundation::NSTimer;
use serde::{Deserialize, Serialize};

use crate::app::Event;
use crate::engine::multi_live::NativeGate;
use crate::engine::static_baseline::{StaticBaselineStatus, StaticLane};
use crate::engine::artifacts;
use crate::model::scoped_assignment::DisplayKey;
use crate::model::{Item, ItemId};
use crate::paths::Paths;
use crate::platform::desktop as ffi;
use crate::platform::multi_display::{Capture, Whereabouts};
#[cfg(test)]
use crate::platform::spaces;
use crate::platform::{cancel_timer, schedule_timer};
use uuid::Uuid;

const SWAP_VERSION: u32 = 1;
const VERIFY_INTERVAL: f64 = 0.5;
/// Of two changes in a row the system can lose the second one, so a picture that does not show up is sent again.
const RESEND: Duration = milliseconds(1500);
const TRIES: u8 = 4;
const RESTORE_TIMEOUT: Duration = milliseconds(2500);
const RESTORE_RESEND: Duration = milliseconds(600);
const RESTORE_POLL: Duration = milliseconds(50);
/// How long a picture that was sent a moment before may take to show up.
const LANDING: Duration = milliseconds(1000);

/// The system of the tests is five times as fast.
const fn milliseconds(real: u64) -> Duration {
    Duration::from_millis(if cfg!(test) { real / 5 } else { real })
}

const STAGING_WARNING: &str = "System desktop and Lock Screen artwork are unavailable in staging.";

const MULTI_NATIVE_WARNING: &str = "With several displays, or with a wallpaper chosen for one display, LiveWall leaves the desktop pictures of macOS alone. The Lock Screen shows those.";

const SPACE_IDENTITY_WARNING: &str =
    "LiveWall leaves the macOS picture of the first desktop alone. The Lock Screen may show that one.";

// The API's raw empty token can be returned for the default desktop even
// when CGS reports a positive numeric Space ID. Neither that ID nor a
// fabricated UUID proves what the native wallpaper setter would address.
pub(super) fn exact_space_uuid(raw: &str) -> bool {
    !raw.is_empty() && raw != "*"
}

pub(super) fn setter_space(mode: Mode, raw: &str) -> bool {
    exact_space_uuid(raw) || (mode == Mode::Screen && raw == "*")
}

fn identity_warning(mode: Mode, targets: &[Target]) -> Option<&'static str> {
    targets.iter().any(|target| !setter_space(mode, &target.space)).then_some(SPACE_IDENTITY_WARNING)
}

// A legacy path can only be cleared after every currently known display
// has independently identifiable User Spaces. Empty or duplicate raw
// identifiers, fallback topology, and incomplete lists are not evidence.
#[cfg(test)]
fn exact_user_spaces(topology: &spaces::Topology) -> Option<BTreeSet<&str>> {
    if topology.fallback {
        return None;
    }
    let mut exact = BTreeSet::new();
    for space in topology.spaces.iter().filter(|space| space.kind == spaces::SpaceKind::User) {
        if !exact_space_uuid(&space.uuid) || !exact.insert(space.uuid.as_str()) {
            return None;
        }
    }
    (!exact.is_empty()).then_some(exact)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    PerSpace,
    Screen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub space: String,
    pub display_id: u32,
}

impl Target {
    fn key(&self, mode: Mode) -> String {
        surface_key(mode, self.display_id, &self.space)
    }
}

// The screen fallback uses the same logical Space (often `*`) on different
// physical displays. Never let a change of primary display reuse its saved
// original or pending takeover. Per-Space UUID keys are unchanged.
fn surface_key(mode: Mode, display: u32, space: &str) -> String {
    match mode {
        Mode::PerSpace => space.to_owned(),
        Mode::Screen => format!("screen:{display}:{space}"),
    }
}

#[derive(Clone, Copy)]
pub struct Protection<'a> {
    pub targets: &'a [Target],
    pub spaces: &'a [String],
    pub safe: &'a BTreeMap<String, String>,
    pub neutral: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    pub space: String,
    pub display_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_uuid: Option<String>,
    pub config: Option<String>,
    pub url: Option<String>,
    pub taken_at: jiff::Timestamp,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SwapState {
    v: u32,
    mode: Mode,
    surfaces: BTreeMap<String, Original>,
}

impl Default for SwapState {
    fn default() -> Self {
        return Self { v: SWAP_VERSION, mode: Mode::PerSpace, surfaces: BTreeMap::new() };
    }
}

fn rekey_recorded(mode: Mode, recorded: BTreeMap<String, Original>) -> Option<BTreeMap<String, Original>> {
    // Never collapse distinct historical records onto the same derived key.
    // An ambiguous legacy manifest stays byte-for-byte untouched on disk.
    let mut result = BTreeMap::new();
    for original in recorded.into_values() {
        let key = surface_key(mode, original.display_id, &original.space);
        if result.insert(key, original).is_some() {
            return None;
        }
    }
    Some(result)
}

fn capture_targets(mode: Mode, recorded: &BTreeMap<String, Original>, targets: &[Target]) -> Vec<Target> {
    return targets
        .iter()
        .filter(|target| setter_space(mode, &target.space) && !recorded.contains_key(&target.key(mode)))
        .cloned()
        .collect();
}

fn apply_targets(
    mode: Mode,
    recorded: &BTreeMap<String, Original>,
    applied: &BTreeMap<String, String>,
    stills: &BTreeMap<String, String>,
    targets: &[Target],
) -> Vec<(Target, String)> {
    let mut plan = Vec::new();
    for target in targets {
        let surface = target.key(mode);
        if !setter_space(mode, &target.space) || !recorded.contains_key(&surface) {
            continue;
        }
        let Some(still) = stills.get(&target.space) else { continue };
        if applied.get(&surface) == Some(still) {
            continue;
        }
        plan.push((target.clone(), still.clone()));
    }
    return plan;
}

fn root_paths(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    // Keep the lexical path even when a media volume is offline. Also record
    // canonical spellings so a /tmp-style alias cannot hide private artwork.
    let mut paths = BTreeSet::new();
    for root in roots {
        if let Ok(canonical) = root.canonicalize() {
            paths.insert(canonical);
        }
        paths.insert(root);
    }
    paths.into_iter().collect()
}

fn under_roots(path: &str, roots: &[PathBuf]) -> bool {
    let path = Path::new(path);
    roots.iter().any(|root| path.starts_with(root))
}

// A native readback may still name private managed artwork while the library
// is sealed, including an old media root, alias or a takeover awaiting
// replacement. Being outside the current private root does not prove public
// ownership. Hide raw paths in sealed IPC diagnostics without any new file
// access; internal ownership and native readback checks keep the original.
fn diagnostic_path(path: Option<String>, unlocked: bool) -> Option<String> {
    if unlocked { path } else { None }
}

pub fn is_owned(original: &Original, owned: &[PathBuf]) -> bool {
    return original.url.as_deref().is_some_and(|url| under_roots(url, owned));
}

fn captured_identity(original: &Original, target: &Target, display_uuid: &str) -> bool {
    !target.space.is_empty()
        && original.display_id == target.display_id
        && original.space == target.space
        && original.display_uuid.as_deref().is_some_and(|uuid| uuid.eq_ignore_ascii_case(display_uuid))
}

/// The originals that can be given back. A picture of the library is nothing to go back to.
fn restore_list(recorded: &BTreeMap<String, Original>, owned: &[PathBuf]) -> BTreeMap<String, Original> {
    recorded
        .iter()
        .filter(|(_, original)| !is_owned(original, owned))
        .map(|(key, original)| (key.clone(), original.clone()))
        .collect()
}

/// The picture a desktop has now.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shown {
    File(String),
    /// A colour or something else macOS does not name a file for.
    Other,
}

impl Shown {
    fn path(&self) -> Option<&str> {
        match self {
            Self::File(path) => Some(path),
            Self::Other => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Done,
    Send,
    Wait,
}

/// The next step on the way back to an original. `ours` tells whose picture the desktop shows, if that is known.
/// Somebody else's is the original or one the user has chosen since, both are right. `landing` is a picture of ours that
/// was sent a moment ago.
fn restore_step(ours: Option<bool>, landing: bool, sent: Option<Duration>) -> Step {
    match (ours, sent) {
        (None, _) => Step::Wait,
        (Some(false), None) if landing => Step::Wait,
        (Some(false), _) => Step::Done,
        (Some(true), Some(ago)) if ago < RESTORE_RESEND => Step::Wait,
        (Some(true), _) => Step::Send,
    }
}

#[derive(Clone, Debug)]
struct Pending {
    display_id: u32,
    space: String,
    still: String,
    sent: Instant,
    tries: u8,
}

#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
pub struct Desktop {
    api: ffi::DesktopApi,
    mode: Mode,
    inert: bool,
    native_gate: Option<NativeGate>,
    swap_blocked: bool,
    /// The records are from a previous run that did not give the pictures back.
    leftover: bool,
    owned: Vec<PathBuf>,
    private: Vec<PathBuf>,
    artifacts: Option<artifacts::Store>,
    static_lane: StaticLane,
    recorded: BTreeMap<String, Original>,
    applied: BTreeMap<String, String>,
    pending: BTreeMap<String, Pending>,
    deferred: BTreeMap<String, (Target, String)>,
    timer: Option<objc2::rc::Retained<NSTimer>>,
    locked: bool,
    last_error: Option<String>,
}

impl Desktop {
    pub(super) fn new(
        mode: Mode,
        owned: Vec<PathBuf>,
        private: Vec<PathBuf>,
        artifacts: Option<artifacts::Store>,
    ) -> Self {
        if crate::staging_active() {
            return Self::staging();
        }
        Self::with_api(ffi::DesktopApi::load(), mode, owned, private, artifacts, false)
    }

    pub(super) fn staging() -> Self {
        // No API resolution, native identity, historical swap recovery, or
        // desktop artifact lease authority can enter an inert fixture.
        Self::with_api(ffi::DesktopApi::disabled(), Mode::Screen, Vec::new(), Vec::new(), None, true)
    }

    fn with_api(
        api: ffi::DesktopApi,
        mode: Mode,
        owned: Vec<PathBuf>,
        private: Vec<PathBuf>,
        artifacts: Option<artifacts::Store>,
        inert: bool,
    ) -> Self {
        let static_lane = StaticLane::new(artifacts.as_ref(), inert);
        return Self {
            api,
            mode,
            inert,
            native_gate: None,
            swap_blocked: false,
            leftover: false,
            owned: root_paths(owned),
            private: root_paths(private),
            artifacts,
            static_lane,
            recorded: BTreeMap::new(),
            applied: BTreeMap::new(),
            pending: BTreeMap::new(),
            deferred: BTreeMap::new(),
            timer: None,
            locked: false,
            last_error: inert.then(|| STAGING_WARNING.to_owned()),
        };
    }

    fn unavailable(&self) -> bool {
        self.inert || crate::staging_active()
    }

    /// Only the old separately verified single-screen route can issue an
    /// ordinary native desktop setter. This is not a new native lease release
    /// or the dedicated static lane's authority. Unissued deferred attempts
    /// may be discarded, issued records and durable leases must remain.
    pub(super) fn set_native_gate(&mut self, gate: Option<NativeGate>) {
        self.native_gate = gate;
        if self.native_suspended() {
            self.deferred.clear();
            if !self.static_lane.held() {
                cancel_timer(self.timer.take());
            }
        } else {
            self.schedule();
        }
    }

    pub(super) fn native_suspended(&self) -> bool {
        self.native_gate.is_none()
    }

    fn fresh_native(&self, mtm: MainThreadMarker) -> bool {
        !self.unavailable() && !self.static_lane.held() && self.native_gate.as_ref().is_some_and(|gate| gate.fresh(mtm))
    }

    pub(super) fn native_targets(&self) -> Vec<Target> {
        self.native_gate.as_ref().map(|gate| gate.targets(self.mode)).unwrap_or_default()
    }

    fn physical_matches(&self, display: u32, raw_uuid: &str) -> bool {
        self.native_gate.as_ref().is_some_and(|gate| gate.physical_matches(display, raw_uuid))
    }

    fn fresh_target(&self, mtm: MainThreadMarker, target: &Target) -> bool {
        self.can_request(target) && self.fresh_native(mtm)
    }

    /// Nothing when the system does not tell.
    fn picture(&self, mtm: MainThreadMarker, display: u32, space: &str) -> Option<Shown> {
        match self.mode {
            Mode::PerSpace => {
                let config = self.api.copy(display, space).filter(|config| !ffi::is_empty(config))?;
                Some(ffi::image_path(&config).map_or(Shown::Other, Shown::File))
            }
            Mode::Screen => ffi::screen_path(mtm, display).map(Shown::File),
        }
    }

    fn ours(&self, shown: &Shown) -> bool {
        shown.path().is_some_and(|path| {
            under_roots(path, &self.owned)
                || self.applied.values().any(|still| still == path)
                || self.artifacts.as_ref().is_some_and(|store| store.knows(path))
        })
    }
    /// Reads what a previous run wrote down. The pictures come back with the next `restore`.
    pub fn recover(&mut self) {
        if self.unavailable() || self.static_lane.held() {
            return;
        }
        let Some(artifacts) = &self.artifacts else {
            return;
        };
        let state = match artifacts.load_swap::<SwapState>() {
            Ok(Some(state)) if state.v == SWAP_VERSION => state,
            Ok(None) => return,
            _ => {
                self.swap_blocked = true;
                self.last_error = Some(
                    "Desktop original manifest could not be verified; system wallpaper changes are suspended.".into(),
                );
                tracing::warn!("preserving unresolved desktop original manifest");
                return;
            }
        };
        let Some(recorded) = rekey_recorded(state.mode, state.surfaces) else {
            self.swap_blocked = true;
            self.last_error =
                Some("Desktop original identities are ambiguous; system wallpaper changes are suspended.".into());
            tracing::warn!("preserving ambiguous historical desktop original manifest");
            return;
        };
        tracing::info!(desktops = recorded.len(), "a previous run did not give the desktop pictures back");
        self.mode = state.mode;
        self.leftover = !recorded.is_empty();
        self.recorded = recorded;
    }

    /// Whether pictures have to be given back now: those a previous run left behind, and all of them once the app does
    /// not set any more.
    pub(super) fn owes_originals(&self, following: bool) -> bool {
        self.leftover || (!following && !self.applied.is_empty())
    }
    pub fn update(
        &mut self,
        mtm: MainThreadMarker,
        targets: &[Target],
        stills: &BTreeMap<String, String>,
        force: bool,
    ) {
        if self.unavailable()
            || self.native_suspended()
            || self.static_lane.held()
            || self.artifacts.is_none()
            || self.swap_blocked
        {
            return;
        }
        if !self.fresh_native(mtm) {
            self.set_native_gate(None);
            return;
        }
        self.observe_leases(mtm);
        if force {
            self.recheck(mtm, targets);
        }
        // Do not record or later restore an unrelated desktop which has no
        // actual still to apply.
        let requested: Vec<_> = targets.iter().filter(|target| stills.contains_key(&target.space)).cloned().collect();
        self.capture(mtm, &requested);
        self.apply(mtm, targets, stills);
        self.schedule();
    }

    // A picture that is set again is loaded again by the system, so only one that is no longer ours is.
    fn recheck(&mut self, mtm: MainThreadMarker, targets: &[Target]) {
        if self.mode == Mode::Screen {
            // Only refresh the current targets. Keep takeovers on a previously
            // primary display tracked for privacy restoration and final quit.
            for target in targets {
                self.applied.remove(&target.key(self.mode));
            }
            return;
        }
        self.applied.retain(|space, _| targets.iter().any(|target| target.space == *space));
        for target in targets {
            let Some(shown) = self.picture(mtm, target.display_id, &target.space) else { continue };
            if shown.path().is_some_and(|path| self.applied.get(&target.space).is_some_and(|still| still == path)) {
                continue;
            }
            // The user has chosen another picture since. That is the one to give back.
            if !self.pending.contains_key(&target.space) && !self.ours(&shown) {
                self.recorded.remove(&target.space);
            }
            self.applied.remove(&target.space);
        }
    }
    pub(super) fn can_request(&self, target: &Target) -> bool {
        !self.unavailable()
            && !self.native_suspended()
            && !self.static_lane.held()
            && setter_space(self.mode, &target.space)
            && self.native_gate.as_ref().is_some_and(|gate| gate.target(target, self.mode))
    }

    pub(super) fn static_baseline_status(&self) -> StaticBaselineStatus {
        self.static_lane.status()
    }
    pub(super) fn static_baseline_held(&self) -> bool {
        self.static_lane.held()
    }
    pub(super) fn static_baseline_blocks_item(&self, item: ItemId) -> bool {
        self.static_lane.blocks_item(item)
    }
    pub(super) fn static_baseline_revision(&self) -> Option<Uuid> {
        self.static_lane.revision()
    }
    pub(super) fn clear_static_baseline_plan(&mut self) {
        self.static_lane.clear_plan();
    }
    pub(super) fn static_baseline_authority_changed(&mut self) {
        self.static_lane.authority_changed();
        if self.static_lane.held() && self.pending.is_empty() {
            cancel_timer(self.timer.take());
        }
    }
    fn static_quiet(&self) -> bool {
        !self.unavailable()
            && !self.locked
            && !self.swap_blocked
            && self.recorded.is_empty()
            && self.applied.is_empty()
            && self.pending.is_empty()
            && self.deferred.is_empty()
    }
    pub(super) fn static_baseline_plan(
        &mut self,
        mtm: MainThreadMarker,
        item: &Item,
        paths: &Paths,
    ) -> std::io::Result<Uuid> {
        self.static_lane.clear_plan();
        if !self.static_quiet() {
            return Err(std::io::Error::other("An existing desktop operation is unresolved."));
        }
        let store = self.artifacts.as_ref().ok_or_else(|| std::io::Error::other("Desktop owner unavailable."))?;
        if store.load_swap::<SwapState>()?.is_some() {
            return Err(std::io::Error::other("An existing desktop original is unresolved."));
        }
        self.static_lane.plan(mtm, store, item, paths)
    }
    pub(super) fn static_baseline_apply(
        &mut self,
        mtm: MainThreadMarker,
        item: &Item,
        token: Uuid,
        paths: &Paths,
    ) -> std::io::Result<()> {
        if !self.static_quiet() {
            self.static_lane.clear_plan();
            return Err(std::io::Error::other("An existing desktop operation is unresolved."));
        }
        let store = self.artifacts.as_ref().ok_or_else(|| std::io::Error::other("Desktop owner unavailable."))?;
        if !matches!(store.load_swap::<SwapState>(), Ok(None)) {
            self.static_lane.clear_plan();
            return Err(std::io::Error::other("An existing desktop original is unresolved."));
        }
        let result = self.static_lane.apply(mtm, store, item, token, paths);
        self.schedule();
        result
    }
    pub(super) fn static_baseline_restore(&mut self, mtm: MainThreadMarker) -> std::io::Result<()> {
        self.static_lane.clear_plan();
        if self.unavailable() || self.locked {
            return Err(std::io::Error::other("The screen is unavailable."));
        }
        let store = self.artifacts.as_ref().ok_or_else(|| std::io::Error::other("Desktop owner unavailable."))?;
        let result = self.static_lane.restore(mtm, store);
        self.schedule();
        result
    }

    pub(super) fn identity_warning(&self, targets: &[Target]) -> Option<&'static str> {
        if self.unavailable() {
            Some(STAGING_WARNING)
        } else if self.native_suspended() {
            Some(MULTI_NATIVE_WARNING)
        } else if targets.is_empty() || self.native_gate.as_ref().is_some_and(|gate| !gate.names_every_desktop()) {
            Some(SPACE_IDENTITY_WARNING)
        } else {
            identity_warning(self.mode, targets)
        }
    }

    fn lease_target(&self, target: &Target) -> Option<artifacts::LeaseTarget> {
        if !self.can_request(target) {
            return None;
        }
        Some(artifacts::LeaseTarget {
            mode: self.mode,
            display_id: target.display_id,
            display_uuid: self.native_gate.as_ref()?.identity(target.display_id)?.as_str().to_owned(),
            space: target.space.clone(),
            default_authority: None,
        })
    }
    // No OS setter is called until the exact potential use is durable.
    fn begin_lease(&self, target: &Target, artifact: Option<String>, expected: Option<String>) -> bool {
        if self.swap_blocked || !self.can_request(target) {
            return false;
        }
        let Some(store) = &self.artifacts else {
            return false;
        };
        let Some(target) = self.lease_target(target) else {
            return false;
        };
        if let Err(error) = store.begin(target, uuid::Uuid::new_v4(), artifact, expected) {
            tracing::warn!(%error,"desktop write refused: artwork lease could not be recorded");
            return false;
        }
        true
    }

    /// Lets go of the files the desktops do not show any more, by what the system says they show. No timeout is a proof.
    pub(super) fn observe_leases(&self, mtm: MainThreadMarker) {
        if self.unavailable() || self.native_suspended() || self.static_lane.held() {
            return;
        }
        let Some(store) = &self.artifacts else {
            return;
        };
        let mut held = store.held().unwrap_or_default();
        held.retain(|(target, _)| {
            let actual = Target { display_id: target.display_id, space: target.space.clone() };
            target.mode == self.mode
                && self.can_request(&actual)
                && self.physical_matches(target.display_id, &target.display_uuid)
        });
        if held.is_empty() || !self.fresh_native(mtm) {
            return;
        }
        let shown: Vec<_> =
            held.iter().map(|(target, _)| self.picture(mtm, target.display_id, &target.space)).collect();
        if !self.fresh_native(mtm) {
            return;
        }
        for ((target, last), shown) in held.iter().zip(shown) {
            let result = match (last, shown) {
                (Some(last), Some(Shown::File(path))) if last.expected.as_ref() == Some(&path) => {
                    store.confirm(target, last.token, &path).map(|_| ())
                }
                // Somebody else's picture, and none of ours is on its way.
                (last, Some(shown))
                    if last.as_ref().is_none_or(|last| last.artifact.is_none()) && !self.ours(&shown) =>
                {
                    store.settle(|one| one == target)
                }
                _ => continue,
            };
            if let Err(error) = result {
                tracing::warn!(%error, "retaining unresolved artwork lease");
            }
        }
    }

    /// Lets go of the files of desktops that were removed.
    pub(super) fn release_removed(&self, displays: &Capture) {
        let removed = |target: &artifacts::LeaseTarget| {
            let display = DisplayKey::parse(&target.display_uuid);
            displays.whereabouts(&target.space, display.as_ref(), target.display_id) == Whereabouts::Removed
        };
        if !self.unavailable()
            && let Some(store) = &self.artifacts
            && let Err(error) = store.settle(removed)
        {
            tracing::warn!(%error, "cannot release the pictures of removed desktops");
        }
    }

    /// The files all desktops show now. Nothing when that is not known for every one of them, or a picture is on its way.
    pub(super) fn pictures(&self, displays: &Capture) -> Option<HashSet<String>> {
        if self.unavailable()
            || self.static_lane.held()
            || self.mode != Mode::PerSpace
            || !self.pending.is_empty()
            || !self.deferred.is_empty()
            || !displays.complete()
        {
            return None;
        }
        let mut seen = HashSet::new();
        for display in &displays.displays {
            for desktop in display.desktops() {
                let config = self.api.copy(display.display_number, &desktop.raw_uuid)?;
                if ffi::is_empty(&config) {
                    return None;
                }
                if let Some(path) = ffi::image_path(&config) {
                    seen.extend(Path::new(&path).canonicalize().ok().and_then(|path| path.into_os_string().into_string().ok()));
                    seen.insert(path);
                }
            }
        }
        Some(seen)
    }
    pub fn on_lock(&mut self) {
        if !self.unavailable() {
            self.locked = true;
            self.static_baseline_authority_changed();
        }
    }

    pub fn settled(&self) -> bool {
        return self.pending.is_empty() && !self.static_lane.held();
    }

    /// Inert reopened production holds have no in-memory desktop effects.
    /// Their durable evidence is checked separately through the App owner lock.
    pub(super) fn update_restore_memory_clear(&self) -> bool {
        self.inert || (!self.swap_blocked && self.recorded.is_empty() && self.applied.is_empty())
    }

    /// Installation must not begin while an already-issued native setter is
    /// awaiting affirmative readback. A suspended native gate is not proof
    /// of settlement. Unissued deferred attempts can be discarded safely.
    pub(super) fn update_install_idle(&self, media_idle: bool) -> bool {
        media_idle && self.settled()
    }

    pub fn stills_in_use(&self) -> impl Iterator<Item = &str> {
        return self
            .applied
            .values()
            .chain(self.pending.values().map(|pending| &pending.still))
            .chain(self.deferred.values().map(|(_, still)| still))
            .map(String::as_str)
            .chain(self.recorded.values().filter_map(|original| original.url.as_deref()));
    }

    pub fn on_unlock(&mut self, mtm: MainThreadMarker, targets: &[Target], stills: &BTreeMap<String, String>) {
        if self.unavailable() {
            return;
        }
        self.locked = false;
        self.update(mtm, targets, stills, true);
    }

    fn capture(&mut self, mtm: MainThreadMarker, targets: &[Target]) {
        for target in targets {
            // The number of a display can be another one after a restart.
            if let Some(original) = self.recorded.get_mut(&target.key(self.mode))
                && let Some(gate) = &self.native_gate
                && original.display_uuid.as_deref().is_some_and(|uuid| gate.physical_matches(target.display_id, uuid))
            {
                original.display_id = target.display_id;
            }
        }
        let needed = capture_targets(self.mode, &self.recorded, targets);
        if needed.is_empty() {
            return;
        }
        let before = self.recorded.clone();
        for target in needed {
            if !self.fresh_target(mtm, &target) {
                continue;
            }
            let surface = target.key(self.mode);
            let Some(display_uuid) = self.lease_target(&target).map(|lease| lease.display_uuid) else {
                continue;
            };
            let original = match self.mode {
                Mode::PerSpace => {
                    // Without something to go back to the desktop is left alone.
                    let config = self.api.copy(target.display_id, &target.space).filter(|config| !ffi::is_empty(config));
                    let Some((url, encoded)) = config.and_then(|config| Some((ffi::image_path(&config), ffi::encode(&config)?)))
                    else {
                        continue;
                    };
                    Original {
                        space: target.space.clone(),
                        display_id: target.display_id,
                        display_uuid: Some(display_uuid.clone()),
                        url,
                        config: Some(encoded),
                        taken_at: jiff::Timestamp::now(),
                    }
                }
                Mode::Screen => {
                    let Some(url) = ffi::screen_path(mtm, target.display_id) else { continue };
                    Original {
                        space: target.space.clone(),
                        display_id: target.display_id,
                        display_uuid: Some(display_uuid.clone()),
                        url: Some(url),
                        config: None,
                        taken_at: jiff::Timestamp::now(),
                    }
                }
            };
            if is_owned(&original, &self.owned) {
                // An owned leftover is not a verified foreign original for
                // this display/Space. Never borrow another surface's wallpaper.
                continue;
            }
            if !self.fresh_target(mtm, &target) {
                continue;
            }
            self.recorded.insert(surface, original);
        }
        if self.recorded != before && !self.persist() {
            // No new desktop writes until the matching original is durable.
            self.recorded = before;
        }
    }

    fn apply(&mut self, mtm: MainThreadMarker, targets: &[Target], stills: &BTreeMap<String, String>) {
        if self.locked && self.mode == Mode::Screen {
            return;
        }
        let mode = self.mode;
        self.deferred.retain(|surface, (target, still)| {
            targets.iter().any(|current| current.key(mode) == *surface) && stills.get(&target.space) == Some(still)
        });
        for (target, still) in apply_targets(mode, &self.recorded, &self.applied, stills, targets) {
            let surface = target.key(mode);
            if let Some(pending) = self.pending.get(&surface) {
                if pending.still == still {
                    self.deferred.remove(&surface);
                } else {
                    self.deferred.insert(surface, (target, still));
                }
                continue;
            }
            self.send(mtm, &target, still);
        }
    }

    fn send(&mut self, mtm: MainThreadMarker, target: &Target, still: String) {
        if !self.fresh_target(mtm, target) {
            return;
        }
        let surface = target.key(self.mode);
        let Some(identity) = self.lease_target(target) else {
            return;
        };
        if self
            .recorded
            .get(&surface)
            .is_none_or(|original| !captured_identity(original, target, &identity.display_uuid))
        {
            // Legacy or recycled numeric display IDs do not authorize a new
            // system wallpaper change. Preserve the unresolved original.
            return;
        }
        let neutral = self.artifacts.as_ref().is_some_and(|store| store.is_neutral(&still));
        let artifact = (!neutral).then(|| still.clone());
        if !self.begin_lease(target, artifact, Some(still.clone())) {
            return;
        }
        if !self.fresh_target(mtm, target) {
            return;
        }
        match self.mode {
            Mode::PerSpace => {
                let config = ffi::still_config(&still);
                if !self.api.set(target.display_id, &config, &target.space) {
                    self.last_error = Some("The native desktop picture setter is unavailable.".into());
                    return;
                }
            }
            Mode::Screen => {
                if ffi::screen_set(mtm, target.display_id, &still).is_err() {
                    // A localized native error may contain a private URL.
                    self.last_error = Some("macOS refused the system wallpaper request.".into());
                    return;
                }
            }
        }
        self.applied.insert(surface.clone(), still.clone());
        let tries = self.pending.get(&surface).filter(|last| last.still == still).map_or(1, |last| last.tries);
        self.pending.insert(
            surface,
            Pending {
                display_id: target.display_id,
                space: target.space.clone(),
                still,
                sent: Instant::now(),
                tries,
            },
        );
    }

    fn schedule(&mut self) {
        if (self.pending.is_empty() && !self.static_lane.needs_tick()) || self.timer.is_some() {
            return;
        }
        let interval = if self.static_lane.needs_tick() { 0.25 } else { VERIFY_INTERVAL };
        self.timer = Some(schedule_timer(interval, true, || Event::DesktopVerify));
    }

    pub fn verify_tick(&mut self, mtm: MainThreadMarker) {
        if self.unavailable() {
            return;
        }
        if self.static_lane.held() {
            if let Some(store) = &self.artifacts {
                self.static_lane.verify_tick(mtm, store);
            }
            if !self.static_lane.needs_tick() {
                cancel_timer(self.timer.take());
            }
            return;
        }
        if !self.fresh_native(mtm) {
            self.set_native_gate(None);
            return;
        }
        self.observe_leases(mtm);
        for surface in self.pending.keys().cloned().collect::<Vec<_>>() {
            let Some(pending) = self.pending.get_mut(&surface) else { continue };
            let target = Target { display_id: pending.display_id, space: pending.space.clone() };
            let (still, late, tries) = (pending.still.clone(), pending.sent.elapsed() >= RESEND, pending.tries);
            let arrived = self
                .lease_target(&target)
                .is_some_and(|lease| self.artifacts.as_ref().is_some_and(|store| store.confirmed(&lease, &still)));
            if !arrived && !late {
                continue;
            }
            if !arrived && tries < TRIES && !self.deferred.contains_key(&surface) {
                if let Some(pending) = self.pending.get_mut(&surface) {
                    (pending.sent, pending.tries) = (Instant::now(), tries + 1);
                }
                self.send(mtm, &target, still);
                continue;
            }
            self.pending.remove(&surface);
            if !arrived {
                tracing::warn!(tries, "macOS does not take the desktop picture");
                self.applied.remove(&surface);
            }
            if let Some((target, still)) = self.deferred.remove(&surface) {
                self.send(mtm, &target, still);
            }
        }
        if self.pending.is_empty() {
            self.stop_verify();
        }
    }
    fn stop_verify(&mut self) {
        cancel_timer(self.timer.take());
        self.pending.clear();
        self.deferred.clear();
    }

    /// Gives the desktops the pictures back they had before. `look` reads the displays. What is not back within a moment
    /// stays written down for the next time.
    pub fn restore(&mut self, mtm: MainThreadMarker, look: impl Fn() -> Option<Capture>) {
        if self.unavailable() {
            return;
        }
        if self.static_lane.held() {
            // Dedicated static selection persists until explicit Restore.
            // Ordinary Quit/startup must not issue its native setter.
            self.static_baseline_authority_changed();
            self.stop_verify();
            return;
        }
        if self.swap_blocked || self.artifacts.is_none() {
            self.stop_verify();
            return;
        }
        let mut open = restore_list(&self.recorded, &self.owned);
        let over = self.give_back(mtm, &mut open, look);
        self.stop_verify();
        self.applied.clear();
        self.leftover = false;
        self.recorded = open;
        let Some(store) = &self.artifacts else { return };
        let released = store.settle(|target| {
            over.iter().any(|original| {
                target.space == original.space
                    && original.display_uuid.as_ref().is_none_or(|uuid| uuid.eq_ignore_ascii_case(&target.display_uuid))
            })
        });
        if let Err(error) = released {
            tracing::warn!(%error, "cannot release the desktop pictures");
        }
        if !self.recorded.is_empty() {
            tracing::warn!(left = self.recorded.len(), "not all desktop pictures are back");
            self.persist();
        } else if let Err(error) = store.clear_swap() {
            tracing::warn!(%error, "cannot remove the record of the desktop pictures");
        }
    }

    /// Takes what is done out of `open` and returns it.
    fn give_back(
        &self,
        mtm: MainThreadMarker,
        open: &mut BTreeMap<String, Original>,
        look: impl Fn() -> Option<Capture>,
    ) -> Vec<Original> {
        let start = Instant::now();
        let mut sent = BTreeMap::<String, Instant>::new();
        let mut over = Vec::new();
        while !open.is_empty() {
            let displays = look();
            let mut waiting = displays.is_none() && start.elapsed() < LANDING;
            for (key, original) in open.clone() {
                let Some(displays) = &displays else { break };
                let step = match self.find(displays, &original) {
                    Whereabouts::Unknown => continue,
                    Whereabouts::Removed => Step::Done,
                    Whereabouts::Here(display) => {
                        let landing = self.pending.contains_key(&key) && start.elapsed() < LANDING;
                        let ours = self.picture(mtm, display, &original.space).map(|shown| self.ours(&shown));
                        let step = restore_step(ours, landing, sent.get(&key).map(Instant::elapsed));
                        if step == Step::Send {
                            if !self.put_back(mtm, display, &original) {
                                continue;
                            }
                            sent.insert(key.clone(), Instant::now());
                        }
                        step
                    }
                };
                if step == Step::Done {
                    over.extend(open.remove(&key));
                } else {
                    waiting = true;
                }
            }
            if !waiting || start.elapsed() >= RESTORE_TIMEOUT {
                break;
            }
            std::thread::sleep(RESTORE_POLL);
        }
        over
    }

    fn find(&self, displays: &Capture, original: &Original) -> Whereabouts {
        if self.mode == Mode::Screen {
            // Only the picture of the desktop in front can be set.
            let in_front = displays.displays.iter().any(|display| {
                display.display_number == original.display_id
                    && display.desktops().any(|desktop| desktop.raw_uuid == original.space && display.shows(desktop))
            });
            return if in_front { Whereabouts::Here(original.display_id) } else { Whereabouts::Unknown };
        }        let display = original.display_uuid.as_deref().and_then(DisplayKey::parse);
        displays.whereabouts(&original.space, display.as_ref(), original.display_id)
    }

    fn put_back(&self, mtm: MainThreadMarker, display: u32, original: &Original) -> bool {
        match self.mode {
            Mode::PerSpace => original
                .config
                .as_deref()
                .and_then(ffi::decode)
                .filter(|config| !ffi::is_empty(config))
                .is_some_and(|config| self.api.set(display, &config, &original.space)),
            Mode::Screen => {
                original.url.as_deref().is_some_and(|path| ffi::screen_set(mtm, display, path).is_ok())
            }
        }
    }
    pub(super) fn surface_key(&self, target: &Target) -> String {
        target.key(self.mode)
    }

    fn durable_private_surfaces(&self) -> BTreeSet<String> {
        self.artifacts
            .as_ref()
            .and_then(|store| store.private_targets().ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|target| {
                let actual = Target { display_id: target.display_id, space: target.space.clone() };
                target.default_authority.is_none()
                    && target.mode == self.mode
                    && self.can_request(&actual)
                    && self.physical_matches(target.display_id, &target.display_uuid)
            })
            .map(|target| surface_key(target.mode, target.display_id, &target.space))
            .collect()
    }

    pub(super) fn private_surfaces(&self) -> Vec<String> {
        let private = move |path: &str| under_roots(path, &self.private);
        let mut keys = self.durable_private_surfaces();
        keys.extend(self.applied.iter().filter(|(_, still)| private(still)).map(|(space, _)| space.clone()));
        keys.extend(self.pending.iter().filter(|(_, pending)| private(&pending.still)).map(|(space, _)| space.clone()));
        keys.extend(self.deferred.iter().filter(|(_, (_, still))| private(still)).map(|(space, _)| space.clone()));
        keys.into_iter()
            .filter(|key| {
                self.recorded.get(key).is_some_and(|original| {
                    let target = Target { display_id: original.display_id, space: original.space.clone() };
                    self.can_request(&target)
                        && original
                            .display_uuid
                            .as_deref()
                            .is_some_and(|uuid| self.physical_matches(original.display_id, uuid))
                })
            })
            .collect()
    }

    pub fn protect(&mut self, mtm: MainThreadMarker, protection: Protection<'_>) {
        if self.unavailable() || self.native_suspended() || self.static_lane.held() || !self.fresh_native(mtm) {
            return;
        }
        let Protection { targets, spaces, safe, neutral } = protection;
        let durable_private = self.durable_private_surfaces();
        for space in spaces {
            let target = targets.iter().find(|target| target.key(self.mode) == *space);
            let allowed = target.and_then(|target| safe.get(&target.space)).map(String::as_str);
            // Older primary displays can still be connected. Use their own
            // recorded identity for restoration/neutral fallback, never the
            // current display's public replacement.
            let captured = self
                .recorded
                .get(space)
                .map(|original| Target { space: original.space.clone(), display_id: original.display_id });
            // Never let a queued private takeover run after privacy has closed.
            if self.deferred.get(space).is_some_and(|(_, still)| Some(still.as_str()) != allowed) {
                self.deferred.remove(space);
            }
            let needs = needs_protected_revert(
                self.applied.get(space).map(String::as_str),
                self.pending.get(space).map(|pending| pending.still.as_str()),
                allowed.or(neutral),
            );
            if !needs
                && (!durable_private.contains(space)
                    || self.applied.contains_key(space)
                    || self.pending.contains_key(space)
                    || target.or(captured.as_ref()).is_some_and(|target| {
                        self.lease_target(target).is_some_and(|lease| {
                            self.artifacts.as_ref().is_some_and(|store| store.safe_target_already_requested(&lease))
                        })
                    }))
            {
                continue;
            }

            // Immediately replace an unsafe in-flight request instead of deferring behind
            // it. Prefer a ready public replacement; otherwise restore the original.
            if let Some((path, target)) = allowed.zip(target)
                && self.send_protected(mtm, target, path)
            {
                continue;
            }

            let restored = self
                .recorded
                .get(space)
                .filter(|original| {
                    !is_owned(original, &self.owned)
                        && original.url.as_deref().is_none_or(|url| !under_roots(url, &self.private))
                        && (self.mode == Mode::PerSpace
                            || original.url.as_deref().is_some_and(|url| Path::new(url).is_file()))
                })
                .is_some_and(|original| self.send_original(mtm, original));
            if restored {
                self.applied.remove(space);
                self.pending.remove(space);
                self.deferred.remove(space);
                continue;
            }
            if let Some((path, target)) = neutral.zip(target.or(captured.as_ref()))
                && self.send_protected(mtm, target, path)
            {
                continue;
            }
            // Keep the unsafe takeover tracked if macOS refuses the restore,
            // so another refresh can retry rather than treating it as gone.
            tracing::warn!(space, "could not replace a private system wallpaper with a safe image");
        }
        if self.pending.is_empty() {
            self.stop_verify();
        }
        self.schedule();
    }

    fn send_protected(&mut self, mtm: MainThreadMarker, target: &Target, path: &str) -> bool {
        let key = target.key(self.mode);
        if let Some(pending) = self.pending.remove(&key) {
            self.applied.entry(key.clone()).or_insert(pending.still);
        }
        self.send(mtm, target, path.to_string());
        self.applied.get(&key).is_some_and(|actual| actual == path)
    }

    pub fn revert(&mut self, mtm: MainThreadMarker, spaces: &[String]) {
        if self.unavailable() || self.native_suspended() || self.static_lane.held() || !self.fresh_native(mtm) {
            return;
        }
        for space in spaces {
            let applied = self.applied.remove(space).is_some();
            let pending = self.pending.remove(space).is_some();
            self.deferred.remove(space);
            if !(applied || pending) {
                continue;
            }
            if let Some(original) = self.recorded.get(space) {
                if is_owned(original, &self.owned) {
                    tracing::warn!(
                        space,
                        "cannot restore a foreign desktop original; avoiding a leftover LiveWall still"
                    );
                } else {
                    self.send_original(mtm, original);
                }
            }
        }
        if self.pending.is_empty() {
            self.stop_verify();
        }
    }

    fn send_original(&self, mtm: MainThreadMarker, original: &Original) -> bool {
        let target = Target { space: original.space.clone(), display_id: original.display_id };
        if !self.fresh_target(mtm, &target) {
            return false;
        }
        let Some(identity) = self.lease_target(&target) else {
            return false;
        };
        captured_identity(original, &target, &identity.display_uuid)
            && self.begin_lease(&target, None, original.url.clone())
            && self.fresh_target(mtm, &target)
            && self.put_back(mtm, target.display_id, original)
    }
    fn persist(&self) -> bool {
        let state = SwapState { v: SWAP_VERSION, mode: self.mode, surfaces: self.recorded.clone() };
        if let Err(error) = self
            .artifacts
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Desktop original owner unavailable."))
            .and_then(|artifacts| artifacts.save_swap(&state))
        {
            tracing::warn!(%error, "cannot save swap state");
            return false;
        }
        true
    }

    pub fn report(&self, mtm: MainThreadMarker, targets: &[Target], unlocked: bool) -> DesktopReport {
        if self.unavailable() {
            return DesktopReport {
                mode: self.mode,
                per_space_available: false,
                locked: false,
                error: Some(STAGING_WARNING.into()),
                surfaces: Vec::new(),
            };
        }
        let fresh = self.fresh_native(mtm);
        let mut surfaces = Vec::new();
        for target in targets {
            let surface = target.key(self.mode);
            let identity = if fresh { self.lease_target(target) } else { None };
            let blocked = identity.is_none();
            let original = identity.as_ref().and_then(|identity| {
                self.recorded
                    .get(&surface)
                    .filter(|original| captured_identity(original, target, &identity.display_uuid))
            });
            let current = if blocked {
                None
            } else {
                match self.mode {
                    Mode::PerSpace => {
                        self.api.copy(target.display_id, &target.space).and_then(|config| ffi::image_path(&config))
                    }
                    Mode::Screen => ffi::screen_path(mtm, target.display_id),
                }
            };
            let requested = original.and_then(|_| self.applied.get(&surface));
            let owned = !blocked
                && requested.is_some_and(|path| current.as_ref() == Some(path))
                && identity.as_ref().is_some_and(|identity| {
                    self.artifacts
                        .as_ref()
                        .is_some_and(|store| requested.is_some_and(|path| store.confirmed(identity, path)))
                });
            surfaces.push(SurfaceStatus {
                space: target.space.clone(),
                captured: original.is_some(),
                original_url: diagnostic_path(original.and_then(|value| value.url.clone()), unlocked),
                taken_at: original.map(|value| value.taken_at),
                current: diagnostic_path(current, unlocked),
                blocked_reason: blocked.then_some(SurfaceBlockReason::UnverifiedSpaceIdentity),
                state: if owned {
                    SurfaceState::Owned
                } else if requested.is_some() {
                    SurfaceState::Requested
                } else {
                    SurfaceState::Idle
                },
            });
        }
        let final_fresh = fresh && self.fresh_native(mtm);
        if !final_fresh {
            for surface in &mut surfaces {
                surface.captured = false;
                surface.original_url = None;
                surface.taken_at = None;
                surface.current = None;
                surface.blocked_reason = Some(SurfaceBlockReason::UnverifiedSpaceIdentity);
                surface.state = SurfaceState::Idle;
            }
        }
        return DesktopReport {
            mode: self.mode,
            per_space_available: self.api.per_space(),
            locked: self.locked,
            error: if self.native_suspended() || !final_fresh {
                Some(MULTI_NATIVE_WARNING.into())
            } else {
                self.last_error.clone().or_else(|| self.identity_warning(targets).map(str::to_owned))
            },
            surfaces,
        };
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SurfaceState {
    Idle,
    Requested,
    Owned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SurfaceBlockReason {
    UnverifiedSpaceIdentity,
}

#[derive(Debug, Serialize)]
pub struct SurfaceStatus {
    pub space: String,
    pub captured: bool,
    pub original_url: Option<String>,
    pub taken_at: Option<jiff::Timestamp>,
    pub current: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<SurfaceBlockReason>,
    pub state: SurfaceState,
}

#[derive(Debug, Serialize)]
pub struct DesktopReport {
    pub mode: Mode,
    pub per_space_available: bool,
    pub locked: bool,
    pub error: Option<String>,
    pub surfaces: Vec<SurfaceStatus>,
}

fn needs_protected_revert(applied: Option<&str>, pending: Option<&str>, safe: Option<&str>) -> bool {
    [applied, pending].into_iter().flatten().any(|path| Some(path) != safe)
}

#[cfg(test)]
#[path = "desktop_stress.rs"]
mod desktop_stress;

#[cfg(test)]
mod tests {
    use super::*;

    fn target(space: &str) -> Target {
        return Target { space: space.into(), display_id: 1 };
    }

    fn original(space: &str) -> Original {
        return Original {
            space: space.into(),
            display_id: 1,
            display_uuid: Some("display-one".into()),
            config: Some("x".into()),
            url: Some("/a.jpg".into()),
            taken_at: jiff::Timestamp::UNIX_EPOCH,
        };
    }

    #[test]
    fn update_install_readiness_requires_settled_issued_native_readback() {
        // Inert adapter: no actual native API, setter or user data. Seed one
        // outstanding in-memory issued setter exactly as the production
        // queue would retain it when native authority is suspended.
        let mut desktop = Desktop::staging();
        assert!(desktop.update_install_idle(true));
        assert!(!desktop.update_install_idle(false));
        desktop.pending.insert(
            "fixture".into(),
            Pending {
                display_id: 1,
                space: "fixture".into(),
                still: "/synthetic/fixture.png".into(),
                sent: Instant::now(),
                tries: 1,
            },
        );
        assert!(!desktop.update_install_idle(true));
        assert!(!desktop.update_install_idle(false));
        desktop.set_native_gate(None);
        assert!(!desktop.update_install_idle(true));
        assert_eq!(desktop.pending.len(), 1);
        // A pure model of an affirmative settlement, not a native readback.
        desktop.pending.clear();
        assert!(desktop.update_install_idle(true));
        assert!(!desktop.update_install_idle(false));
    }

    #[test]
    fn ordinary_memory_restore_debt_is_distinct_from_inert_hold() {
        let mut desktop =
            Desktop::with_api(ffi::DesktopApi::disabled(), Mode::PerSpace, Vec::new(), Vec::new(), None, false);
        assert!(desktop.update_restore_memory_clear());
        assert!(
            Desktop::staging().update_restore_memory_clear(),
            "only the ordinary owner probe then determines readiness"
        );
        let mut prior = original("");
        prior.display_uuid = None;
        desktop.recorded.insert(String::new(), prior);
        assert!(!desktop.update_restore_memory_clear());
        desktop.recorded.clear();
        desktop.applied.insert("fixture".into(), "/fixture/old.png".into());
        assert!(!desktop.update_restore_memory_clear());
        desktop.applied.clear();
        desktop.swap_blocked = true;
        assert!(!desktop.update_restore_memory_clear());
    }

    #[test]
    fn inert_staging_desktop_has_no_native_authority_even_for_exact_nonempty_target() {
        let desktop = Desktop::staging();
        assert!(desktop.unavailable());
        assert!(!desktop.api.per_space());
        assert!(desktop.artifacts.is_none());
        assert!(desktop.recorded.is_empty() && desktop.applied.is_empty());
        assert!(desktop.pending.is_empty() && desktop.deferred.is_empty());
        assert!(desktop.timer.is_none());
        assert!(desktop.stills_in_use().next().is_none());
        for target in [target("S1"), target(""), target("*")] {
            assert!(!desktop.can_request(&target));
            assert_eq!(desktop.identity_warning(&[target]), Some(STAGING_WARNING));
        }
    }

    #[test]
    fn privacy_reverts_an_old_or_pending_still_before_waiting_for_a_safe_replacement() {
        let old = "/private/old.png";
        let safe = "/public/safe.png";
        assert!(needs_protected_revert(Some(old), None, None), "safe image still decoding");
        assert!(needs_protected_revert(None, Some(old), None), "pending takeover also needs cancellation");
        assert!(needs_protected_revert(Some(old), Some(old), Some(safe)), "do not defer safe behind private");
        assert!(!needs_protected_revert(Some(safe), Some(safe), Some(safe)), "never disrupt the safe wallpaper");
        assert!(!needs_protected_revert(None, None, None), "no takeover, leave the original alone");
    }

    #[test]
    fn original_cannot_authorize_a_recycled_numeric_display_or_unknown_legacy() {
        let target = target("S1");
        let captured = original("S1");
        assert!(captured_identity(&captured, &target, "display-one"));
        assert!(!captured_identity(&captured, &target, "different-physical-display"));
        let legacy = Original { display_uuid: None, ..captured.clone() };
        assert!(!captured_identity(&legacy, &target, "display-one"));
        let encoded = serde_json::to_value(&legacy).unwrap();
        assert!(encoded.get("display_uuid").is_none());
        assert_eq!(serde_json::from_value::<Original>(encoded).unwrap(), legacy);
    }

    #[test]
    fn empty_native_space_refuses_capture_apply_restore_identity_and_reports_blocked() {
        let empty = target("");
        let opaque = target("*");
        let concrete = target("S1");
        let targets = [empty.clone(), opaque.clone(), concrete.clone()];
        let stills = BTreeMap::from([
            (String::new(), "/empty.png".into()),
            ("*".into(), "/opaque.png".into()),
            ("S1".into(), "/concrete.png".into()),
        ]);
        for mode in [Mode::PerSpace, Mode::Screen] {
            let mut expected = Vec::new();
            if mode == Mode::Screen {
                expected.push(opaque.clone());
            }
            expected.push(concrete.clone());
            assert_eq!(capture_targets(mode, &BTreeMap::new(), &targets), expected);

            // A loaded prior original is not authority for an empty token.
            // Keep it as unresolved recovery evidence; never plan an apply.
            let recorded = BTreeMap::from([
                (empty.key(mode), original("")),
                (opaque.key(mode), original("*")),
                (concrete.key(mode), original("S1")),
            ]);
            assert!(!captured_identity(&recorded[&empty.key(mode)], &empty, "display-one"));
            assert!(restore_list(&recorded, &[]).values().any(|entry| entry.space.is_empty()));
            let apply = apply_targets(mode, &recorded, &BTreeMap::new(), &stills, &targets);
            assert_eq!(apply.iter().map(|(target, _)| target).collect::<Vec<_>>(), expected.iter().collect::<Vec<_>>());

            assert_eq!(identity_warning(mode, std::slice::from_ref(&empty)), Some(SPACE_IDENTITY_WARNING));
            assert_eq!(identity_warning(mode, std::slice::from_ref(&concrete)), None);
            assert_eq!(
                identity_warning(mode, std::slice::from_ref(&opaque)),
                (mode == Mode::PerSpace).then_some(SPACE_IDENTITY_WARNING)
            );
        }
        let reason = serde_json::to_value(SurfaceBlockReason::UnverifiedSpaceIdentity).unwrap();
        assert_eq!(reason, "unverified-space-identity");
    }

    #[test]
    fn the_first_desktop_gets_live_wallpaper_but_no_system_picture_of_its_own() {
        let user = |uuid: &str, id| spaces::Space { uuid: uuid.into(), id, kind: spaces::SpaceKind::User };
        let empty = spaces::Topology { current: String::new(), spaces: vec![user("", 42)], fallback: false };
        assert!(empty.is_active(""));
        assert_eq!(spaces::plan(&empty), [""]);
        assert!(exact_user_spaces(&empty).is_none());
        let exact = spaces::Topology { current: "S1".into(), spaces: vec![user("S1", 1)], fallback: false };
        assert_eq!(exact_user_spaces(&exact), Some(BTreeSet::from(["S1"])));
        for mixed in [
            vec![user("S1", 1), user("", 42)],
            vec![user("S1", 1), user("*", 42)],
            vec![user("S1", 1), user("S1", 42)],
            vec![],
        ] {
            assert!(exact_user_spaces(&spaces::Topology { spaces: mixed, ..exact.clone() }).is_none());
        }
        assert!(exact_user_spaces(&spaces::Topology { fallback: true, ..exact }).is_none());
    }

    #[test]
    fn ambiguous_historical_rekey_refuses_instead_of_overwriting_original() {
        let one = original("raw-space");
        let mut two = one.clone();
        two.display_id = one.display_id.saturating_add(1);
        assert!(
            rekey_recorded(
                Mode::PerSpace,
                BTreeMap::from([("old-a".into(), one.clone()), ("old-b".into(), two.clone())])
            )
            .is_none()
        );
        assert_eq!(
            rekey_recorded(Mode::Screen, BTreeMap::from([("old-a".into(), one), ("old-b".into(), two)])).unwrap().len(),
            2
        );
    }

    #[test]
    fn fallback_screen_capture_apply_and_legacy_recovery_are_display_specific() {
        let first = Target { space: "*".into(), display_id: 17 };
        let second = Target { space: "*".into(), display_id: 42 };
        let first_original = Original { display_id: 17, url: Some("/first.jpg".into()), ..original("*") };
        let second_original = Original { display_id: 42, url: Some("/second.jpg".into()), ..original("*") };
        let mode = Mode::Screen;
        let mut recorded = rekey_recorded(mode, BTreeMap::from([(String::from("*"), first_original.clone())])).unwrap();
        assert_eq!(recorded.get(&first.key(mode)), Some(&first_original));
        assert_ne!(first.key(mode), second.key(mode));
        assert_eq!(capture_targets(mode, &recorded, &[first.clone(), second.clone()]), vec![second.clone()]);
        let stills = BTreeMap::from([(String::from("*"), String::from("/still.png"))]);
        let applied = BTreeMap::from([(first.key(mode), String::from("/still.png"))]);
        assert!(apply_targets(mode, &recorded, &applied, &stills, std::slice::from_ref(&second)).is_empty());
        recorded.insert(second.key(mode), second_original.clone());
        assert_eq!(
            apply_targets(mode, &recorded, &applied, &stills, &[first, second.clone()]),
            vec![(second, "/still.png".into())]
        );
        let originals = restore_list(&recorded, &[]);
        assert_eq!(originals.into_values().collect::<Vec<_>>(), [first_original, second_original]);
        assert_eq!(rekey_recorded(mode, recorded.clone()).unwrap(), recorded);
    }

    #[test]
    fn private_root_policy_covers_relocated_native_stills_and_rejects_foreign_siblings() {
        let dir = tempfile::tempdir().expect("fixture");
        let control = dir.path().join("control/private");
        let custom = dir.path().join("custom/private/Wallpapers");
        std::fs::create_dir_all(&control).unwrap();
        std::fs::create_dir_all(&custom).unwrap();
        let roots = root_paths(vec![control.clone(), custom.clone()]);
        let private = custom.join("native.png");
        assert!(under_roots(&private.to_string_lossy(), &roots));
        assert!(under_roots(&control.join("Stills/abc.png").to_string_lossy(), &roots));
        assert!(!under_roots(&dir.path().join("custom/private/Wallpapers-other/native.png").to_string_lossy(), &roots));
        let direct = Original { url: Some(private.to_string_lossy().into_owned()), ..original("*") };
        assert!(is_owned(&direct, &roots), "a direct private managed image is not a foreign restore original");
        assert!(restore_list(&BTreeMap::from([(String::from("*"), direct)]), &roots).is_empty());
        assert!(
            needs_protected_revert(Some(&private.to_string_lossy()), None, None),
            "public replacement is still pending"
        );
    }

    #[test]
    fn capture_only_targets_not_already_recorded() {
        let recorded = BTreeMap::from([("S1".to_string(), original("S1"))]);
        let targets = [target("S1"), target("S2")];
        let needed = capture_targets(Mode::PerSpace, &recorded, &targets);
        assert_eq!(needed, vec![target("S2")]);
    }

    #[test]
    fn apply_skips_unrecorded_and_unchanged() {
        let recorded = BTreeMap::from([("S1".to_string(), original("S1")), ("S2".to_string(), original("S2"))]);
        let applied = BTreeMap::from([("S1".to_string(), "/still1.png".to_string())]);
        let stills = BTreeMap::from([
            ("S1".to_string(), "/still1.png".to_string()),
            ("S2".to_string(), "/still2.png".to_string()),
            ("S3".to_string(), "/still3.png".to_string()),
        ]);
        let targets = [target("S1"), target("S2"), target("S3")];
        let plan = apply_targets(Mode::PerSpace, &recorded, &applied, &stills, &targets);
        assert_eq!(plan, vec![(target("S2"), "/still2.png".to_string())]);
    }

    #[test]
    fn apply_retries_when_the_still_changes() {
        let recorded = BTreeMap::from([("S1".to_string(), original("S1"))]);
        let applied = BTreeMap::from([("S1".to_string(), "/old.png".to_string())]);
        let stills = BTreeMap::from([("S1".to_string(), "/new.png".to_string())]);
        let plan = apply_targets(Mode::PerSpace, &recorded, &applied, &stills, &[target("S1")]);
        assert_eq!(plan, vec![(target("S1"), "/new.png".to_string())]);
    }

    #[test]
    fn restore_list_covers_every_recorded_surface() {
        let recorded = BTreeMap::from([("S1".to_string(), original("S1")), ("S2".to_string(), original("S2"))]);
        assert_eq!(restore_list(&recorded, &[]), recorded);
    }

    #[test]
    fn a_leftover_livewall_still_is_never_restored() {
        let owned = vec![PathBuf::from("/data/Stills"), PathBuf::from("/data/private/Stills")];
        let leftover = Original { url: Some("/data/Stills/old.png".into()), ..original("S1") };
        let recorded = BTreeMap::from([("S1".to_string(), leftover), ("S2".to_string(), original("S2"))]);
        let restored = restore_list(&recorded, &owned);
        assert_eq!(restored.into_keys().collect::<Vec<_>>(), ["S2"], "the picture on screen stays instead of an old still");
    }
}

#[cfg(test)]
#[path = "desktop_privacy_tests.rs"]
mod privacy_tests;

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod whole_tests;
