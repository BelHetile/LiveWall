use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_foundation::NSTimer;
use serde::{Deserialize, Serialize};

use crate::app::Event;
use crate::engine::static_baseline::{StaticBaselineStatus, StaticLane};
use crate::engine::{artifacts, display};
use crate::model::{Item, ItemId};
use crate::paths::Paths;
use crate::platform::{cancel_timer, schedule_timer};
use crate::platform::{desktop as ffi, spaces};
use uuid::Uuid;

const SWAP_VERSION: u32 = 1;
const VERIFY_INTERVAL: f64 = 0.1;
const VERIFY_TIMEOUT: Duration = Duration::from_secs(3);
const RESTORE_TIMEOUT: Duration = Duration::from_secs(2);
const RESTORE_POLL: Duration = Duration::from_millis(50);

const STAGING_WARNING: &str = "System desktop and Lock Screen artwork are unavailable in staging.";

const SPACE_IDENTITY_WARNING: &str = "macOS did not provide a verifiable Space identifier. Live wallpaper can continue, but system desktop and Lock Screen still updates for that Space are unavailable.";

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

fn rekey_recorded(mode: Mode, recorded: BTreeMap<String, Original>) -> BTreeMap<String, Original> {
    // Legacy version 1 stored only the logical Space as its map key. The
    // original already records its actual display ID, so no restore target is lost.
    recorded.into_values().map(|original| (surface_key(mode, original.display_id, &original.space), original)).collect()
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
        && original.display_uuid.as_deref() == Some(display_uuid)
}

pub fn restore_list(recorded: &BTreeMap<String, Original>, owned: &[PathBuf]) -> Vec<Original> {
    return recorded.values().filter(|original| !is_owned(original, owned)).cloned().collect();
}

#[derive(Clone, Debug)]
struct Pending {
    display_id: u32,
    space: String,
    still: String,
}

pub struct Desktop {
    api: ffi::DesktopApi,
    mode: Mode,
    inert: bool,
    swap_blocked: bool,
    owned: Vec<PathBuf>,
    private: Vec<PathBuf>,
    artifacts: Option<artifacts::Store>,
    static_lane: StaticLane,
    recorded: BTreeMap<String, Original>,
    applied: BTreeMap<String, String>,
    pending: BTreeMap<String, Pending>,
    deferred: BTreeMap<String, (Target, String)>,
    verify_started: Option<Instant>,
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
            swap_blocked: false,
            owned: root_paths(owned),
            private: root_paths(private),
            artifacts,
            static_lane,
            recorded: BTreeMap::new(),
            applied: BTreeMap::new(),
            pending: BTreeMap::new(),
            deferred: BTreeMap::new(),
            verify_started: None,
            timer: None,
            locked: false,
            last_error: inert.then(|| STAGING_WARNING.to_owned()),
        };
    }

    fn unavailable(&self) -> bool {
        self.inert || crate::staging_active()
    }

    pub fn recover(&mut self, mtm: MainThreadMarker) {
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
        tracing::info!(surfaces = state.surfaces.len(), "restoring desktop pictures from a previous run");
        self.mode = state.mode;
        self.recorded = rekey_recorded(state.mode, state.surfaces);
        let _ = self.send_originals(mtm);
    }

    pub fn update(
        &mut self,
        mtm: MainThreadMarker,
        targets: &[Target],
        stills: &BTreeMap<String, String>,
        force: bool,
    ) {
        if self.unavailable() || self.static_lane.held() || self.artifacts.is_none() || self.swap_blocked {
            return;
        }
        self.observe_leases(mtm);
        if force {
            self.recheck(targets);
        }
        // Do not record or later restore an unrelated desktop which has no
        // actual still to apply.
        let requested: Vec<_> = targets.iter().filter(|target| stills.contains_key(&target.space)).cloned().collect();
        self.capture(mtm, &requested);
        self.apply(mtm, targets, stills);
        self.schedule();
    }

    // A picture that is set again is loaded again by the system, so only one that is no longer ours is.
    fn recheck(&mut self, targets: &[Target]) {
        if self.mode == Mode::Screen {
            // Only refresh the current targets. Keep takeovers on a previously
            // primary display tracked for privacy restoration and final quit.
            for target in targets {
                self.applied.remove(&target.key(self.mode));
            }
            return;
        }
        let api = self.api;
        self.applied.retain(|space, still| {
            let display = targets.iter().find(|target| target.space == *space).map(|target| target.display_id);
            let config = display.and_then(|display| api.copy(display, space));
            return config.and_then(|config| ffi::image_path(&config)).as_ref() == Some(still);
        });
    }

    pub(super) fn screen_mode(&self) -> bool {
        self.mode == Mode::Screen
    }

    pub(super) fn can_request(&self, target: &Target) -> bool {
        !self.unavailable() && !self.static_lane.held() && setter_space(self.mode, &target.space)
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
            self.verify_started = None;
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
        if self.unavailable() { Some(STAGING_WARNING) } else { identity_warning(self.mode, targets) }
    }

    fn lease_target(&self, mtm: MainThreadMarker, target: &Target) -> Option<artifacts::LeaseTarget> {
        Some(artifacts::LeaseTarget {
            mode: self.mode,
            display_id: target.display_id,
            display_uuid: display::lease_uuid(mtm, target.display_id)?,
            space: target.space.clone(),
            default_authority: None,
        })
    }

    // No OS setter is called until the exact potential use is durable.
    fn begin_lease(
        &self,
        mtm: MainThreadMarker,
        target: &Target,
        artifact: Option<String>,
        expected: Option<String>,
    ) -> bool {
        if self.swap_blocked || !self.can_request(target) {
            return false;
        }
        let Some(store) = &self.artifacts else {
            return false;
        };
        let Some(target) = self.lease_target(mtm, target) else {
            return false;
        };
        if let Err(error) = store.begin(target, uuid::Uuid::new_v4(), artifact, expected) {
            tracing::warn!(%error,"desktop write refused: artwork lease could not be recorded");
            return false;
        }
        true
    }

    /// Only actual readback on the same display and Space can release a
    /// predecessor. No timeout, lack of a screen, or missing URL is a release.
    pub(super) fn observe_leases(&self, mtm: MainThreadMarker) {
        if self.unavailable() || self.static_lane.held() {
            return;
        }
        let Some(store) = &self.artifacts else {
            return;
        };
        let Ok(pending) = store.pending() else {
            return;
        };
        for (target, attempt) in pending {
            if target.default_authority.is_some()
                || target.mode != self.mode
                || !exact_space_uuid(&target.space)
                || display::lease_uuid(mtm, target.display_id).as_ref() != Some(&target.display_uuid)
            {
                continue;
            }
            let observed = match target.mode {
                Mode::PerSpace => {
                    self.api.copy(target.display_id, &target.space).and_then(|config| ffi::image_path(&config))
                }
                Mode::Screen => {
                    let topology = crate::platform::spaces::Cgs::load().topology(&target.display_uuid);
                    if topology.fallback || topology.current != target.space {
                        continue;
                    }
                    ffi::screen_path(mtm, target.display_id)
                }
            };
            if let Some(observed) = observed.filter(|observed| attempt.expected.as_ref() == Some(observed))
                && let Err(error) = store.confirm(&target, attempt.token, &observed)
            {
                tracing::warn!(%error,"retaining unresolved artwork lease");
            }
        }
    }

    pub(super) fn exact_readbacks(&self, mtm: MainThreadMarker) -> Option<std::collections::HashSet<String>> {
        // NSScreen fallback cannot verify every inactive Space. Do not infer
        // that any legacy file was released from a single visible screen.
        if self.unavailable()
            || self.static_lane.held()
            || self.swap_blocked
            || self.mode != Mode::PerSpace
            || !self.pending.is_empty()
            || !self.deferred.is_empty()
        {
            return None;
        }
        let displays = display::lease_displays(mtm)?;
        if displays.is_empty() {
            return None;
        }
        let mut known = BTreeSet::new();
        let mut observed = std::collections::HashSet::new();
        let cgs = crate::platform::spaces::Cgs::load();
        for (id, uuid) in &displays {
            let topology = cgs.topology(uuid);
            for space in exact_user_spaces(&topology)? {
                let config = self.api.copy(*id, space)?;
                let path = ffi::image_path(&config)?;
                known.insert((*id, uuid.clone(), space.to_owned()));
                if let Ok(canonical) = Path::new(&path).canonicalize() {
                    observed.insert(canonical.to_string_lossy().into_owned());
                }
                observed.insert(path);
            }
        }
        if known.is_empty()
            || self.recorded.values().any(|original| {
                original
                    .display_uuid
                    .as_ref()
                    .is_none_or(|uuid| !known.contains(&(original.display_id, uuid.clone(), original.space.clone())))
            })
        {
            return None;
        }
        Some(observed)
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
        let needed = capture_targets(self.mode, &self.recorded, targets);
        if needed.is_empty() {
            return;
        }
        let before = self.recorded.clone();
        for target in needed {
            let surface = target.key(self.mode);
            let Some(display_uuid) = display::lease_uuid(mtm, target.display_id) else {
                continue;
            };
            let original = match self.mode {
                Mode::PerSpace => match self.api.copy(target.display_id, &target.space) {
                    Some(config) => Original {
                        space: target.space.clone(),
                        display_id: target.display_id,
                        display_uuid: Some(display_uuid.clone()),
                        url: ffi::image_path(&config),
                        config: ffi::encode(&config),
                        taken_at: jiff::Timestamp::now(),
                    },
                    None => continue,
                },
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
        if !self.can_request(target) {
            return;
        }
        let surface = target.key(self.mode);
        let Some(display_uuid) = display::lease_uuid(mtm, target.display_id) else {
            return;
        };
        if self.recorded.get(&surface).is_none_or(|original| !captured_identity(original, target, &display_uuid)) {
            // Legacy or recycled numeric display IDs do not authorize a new
            // system wallpaper change. Preserve the unresolved original.
            return;
        }
        let neutral = self.artifacts.as_ref().is_some_and(|store| store.is_neutral(&still));
        let artifact = (!neutral).then(|| still.clone());
        if !self.begin_lease(mtm, target, artifact, Some(still.clone())) {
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
        self.pending.insert(surface, Pending { display_id: target.display_id, space: target.space.clone(), still });
        self.verify_started = Some(Instant::now());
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
                self.verify_started = None;
            }
            return;
        }
        self.observe_leases(mtm);
        let timed_out = self.verify_started.is_some_and(|started| started.elapsed() >= VERIFY_TIMEOUT);
        let settled: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, pending)| timed_out || self.read_back(mtm, pending).as_deref() == Some(pending.still.as_str()))
            .map(|(surface, _)| surface.clone())
            .collect();
        if timed_out {
            tracing::warn!(pending = settled.len(), "desktop picture takeover unconfirmed");
        }
        for surface in settled {
            self.pending.remove(&surface);
            if let Some((target, still)) = self.deferred.remove(&surface) {
                self.send(mtm, &target, still);
            }
        }
        if self.pending.is_empty() {
            tracing::info!("desktop picture verification window finished");
            self.stop_verify();
        }
    }

    fn stop_verify(&mut self) {
        cancel_timer(self.timer.take());
        self.verify_started = None;
        self.pending.clear();
        self.deferred.clear();
    }

    fn read_back(&self, mtm: MainThreadMarker, pending: &Pending) -> Option<String> {
        return match self.mode {
            Mode::PerSpace => {
                self.api.copy(pending.display_id, &pending.space).and_then(|config| ffi::image_path(&config))
            }
            Mode::Screen => ffi::screen_path(mtm, pending.display_id),
        };
    }

    pub fn restore(&mut self, mtm: MainThreadMarker) {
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
        self.stop_verify();
        if self.swap_blocked || self.artifacts.is_none() {
            return;
        }
        let restored = self.send_originals(mtm);
        // A disconnected display or unconfirmed/superseded lease is not a
        // confirmed restoration. Preserve its exact original for a later run.
        self.recorded.retain(|key, original| {
            if !setter_space(self.mode, &original.space) {
                return true; // ambiguous prior original is evidence, not a restored target
            }
            let leased = self.artifacts.as_ref().is_none_or(|store| {
                store.has_target_lease(self.mode, original.display_id, &original.space).unwrap_or(true)
            });
            leased || (!restored.contains(key) && !is_owned(original, &self.owned))
        });
        if !self.recorded.is_empty() {
            tracing::warn!(pending = self.recorded.len(), "desktop originals await confirmed restoration");
            self.persist();
            self.applied.clear();
            return;
        }
        if let Some(artifacts) = &self.artifacts
            && let Err(error) = artifacts.clear_swap()
        {
            tracing::warn!(%error,"cannot clear verified desktop original manifest");
        }
        self.recorded.clear();
        self.applied.clear();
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
            .map(|target| surface_key(target.mode, target.display_id, &target.space))
            .collect()
    }

    pub(super) fn private_surfaces(&self) -> Vec<String> {
        let private = move |path: &str| under_roots(path, &self.private);
        let mut keys = self.durable_private_surfaces();
        keys.extend(self.applied.iter().filter(|(_, still)| private(still)).map(|(space, _)| space.clone()));
        keys.extend(self.pending.iter().filter(|(_, pending)| private(&pending.still)).map(|(space, _)| space.clone()));
        keys.extend(self.deferred.iter().filter(|(_, (_, still))| private(still)).map(|(space, _)| space.clone()));
        keys.into_iter().collect()
    }

    pub fn protect(&mut self, mtm: MainThreadMarker, protection: Protection<'_>) {
        if self.unavailable() || self.static_lane.held() {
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
                        self.artifacts.as_ref().is_some_and(|store| {
                            store.safe_target_already_requested(self.mode, target.display_id, &target.space)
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
        if self.unavailable() || self.static_lane.held() {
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

    fn send_originals(&self, mtm: MainThreadMarker) -> BTreeSet<String> {
        let originals = restore_list(&self.recorded, &self.owned);
        let mut attempted = Vec::new();
        let mut restored = BTreeSet::new();
        for original in originals {
            let key = surface_key(self.mode, original.display_id, &original.space);
            if !setter_space(self.mode, &original.space) {
                continue; // retain an unresolved legacy target; no setter or inferred restoration
            }
            // Screen readback is current for this exact display. Don't rewrite
            // it when the original is already there. Per-Space uses the existing
            // best-effort restoration including complete config (not just URL).
            if self.mode == Mode::Screen && self.restored(mtm, &original) {
                restored.insert(key);
            } else if self.send_original(mtm, &original) {
                attempted.push(original);
            }
        }
        self.await_restore(mtm, &attempted);
        self.observe_leases(mtm);
        for original in attempted {
            if self.restored(mtm, &original) {
                restored.insert(surface_key(self.mode, original.display_id, &original.space));
            }
        }
        restored
    }

    fn send_original(&self, mtm: MainThreadMarker, original: &Original) -> bool {
        let target = Target { space: original.space.clone(), display_id: original.display_id };
        if !self.can_request(&target) {
            return false;
        }
        let Some(display_uuid) = display::lease_uuid(mtm, target.display_id) else {
            return false;
        };
        if !captured_identity(original, &target, &display_uuid) {
            return false;
        }
        match self.mode {
            Mode::PerSpace => {
                let Some(encoded) = &original.config else { return false };
                let Some(config) = ffi::decode(encoded) else { return false };
                if ffi::is_empty(&config) {
                    tracing::warn!(space = %original.space, "skipping restore of an empty desktop picture config");
                    return false;
                }
                if !self.begin_lease(mtm, &target, None, original.url.clone()) {
                    return false;
                }
                if !self.api.set(original.display_id, &config, &original.space) {
                    return false;
                }
                self.observe_leases(mtm);
                true
            }
            Mode::Screen => original.url.as_deref().is_some_and(|url| {
                if !self.begin_lease(mtm, &target, None, Some(url.to_owned())) {
                    return false;
                }
                let sent = ffi::screen_set(mtm, original.display_id, url).is_ok();
                if sent {
                    self.observe_leases(mtm);
                }
                sent
            }),
        }
    }

    fn await_restore(&self, mtm: MainThreadMarker, originals: &[Original]) {
        let deadline = Instant::now() + RESTORE_TIMEOUT;
        loop {
            let confirmed = originals.iter().all(|original| self.restored(mtm, original));
            if confirmed || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(RESTORE_POLL);
        }
    }

    fn restored(&self, mtm: MainThreadMarker, original: &Original) -> bool {
        let target = Target { space: original.space.clone(), display_id: original.display_id };
        if !self.can_request(&target)
            || !display::lease_uuid(mtm, target.display_id)
                .is_some_and(|uuid| captured_identity(original, &target, &uuid))
        {
            return false;
        }
        let Some(url) = &original.url else {
            return false;
        };
        return match self.mode {
            Mode::PerSpace => self
                .api
                .copy(original.display_id, &original.space)
                .and_then(|config| ffi::image_path(&config))
                .is_some_and(|value| value.as_str() == url.as_str()),
            Mode::Screen => {
                ffi::screen_path(mtm, original.display_id).is_some_and(|value| value.as_str() == url.as_str())
            }
        };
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
        let mut surfaces = Vec::new();
        for target in targets {
            let surface = target.key(self.mode);
            let original = self.recorded.get(&surface);
            let blocked = !self.can_request(target);
            // An opaque native token may return some URL but cannot identify
            // this Space. Do not present it as that surface's actual picture.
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
            let requested = self.applied.get(&surface);
            let owned = !blocked
                && requested.is_some_and(|path| current.as_ref() == Some(path))
                && original.is_some_and(|original| {
                    display::lease_uuid(mtm, target.display_id)
                        .is_some_and(|uuid| captured_identity(original, target, &uuid))
                })
                && !(self.mode == Mode::Screen && target.space == "*")
                && self.lease_target(mtm, target).is_some_and(|identity| {
                    self.artifacts
                        .as_ref()
                        .is_some_and(|store| requested.is_some_and(|path| store.confirmed(&identity, path)))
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
        return DesktopReport {
            mode: self.mode,
            per_space_available: self.api.per_space(),
            locked: self.locked,
            error: self.last_error.clone().or_else(|| self.identity_warning(targets).map(str::to_owned)),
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
            assert!(restore_list(&recorded, &[]).iter().any(|entry| entry.space.is_empty()));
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
    fn empty_default_uuid_with_positive_native_id_remains_live_plan_not_exact_legacy_readback() {
        let user = |uuid: &str, id| spaces::Space { uuid: uuid.into(), id, kind: spaces::SpaceKind::User };
        let empty = spaces::Topology { current: String::new(), spaces: vec![user("", 42)], fallback: false };
        assert!(empty.is_active(""));
        let plan = spaces::plan(&empty);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].space_id, Some(42));
        assert_eq!(plan[0].key.space, "");
        assert!(!plan[0].can_join_all);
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
    fn fallback_screen_capture_apply_and_legacy_recovery_are_display_specific() {
        let first = Target { space: "*".into(), display_id: 17 };
        let second = Target { space: "*".into(), display_id: 42 };
        let first_original = Original { display_id: 17, url: Some("/first.jpg".into()), ..original("*") };
        let second_original = Original { display_id: 42, url: Some("/second.jpg".into()), ..original("*") };
        let mode = Mode::Screen;
        let mut recorded = rekey_recorded(mode, BTreeMap::from([(String::from("*"), first_original.clone())]));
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
        assert_eq!(originals.len(), 2);
        assert!(originals.contains(&first_original));
        assert!(originals.contains(&second_original));
        assert_eq!(rekey_recorded(mode, recorded.clone()), recorded);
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
        let mut restored: Vec<String> = restore_list(&recorded, &[]).into_iter().map(|value| value.space).collect();
        restored.sort();
        assert_eq!(restored, vec!["S1".to_string(), "S2".to_string()]);
    }

    #[test]
    fn a_leftover_livewall_still_is_never_restored() {
        let owned = vec![PathBuf::from("/data/Stills"), PathBuf::from("/data/private/Stills")];
        let leftover = Original { url: Some("/data/Stills/old.png".into()), ..original("S1") };
        let recorded = BTreeMap::from([("S1".to_string(), leftover), ("S2".to_string(), original("S2"))]);
        let restored: Vec<String> = restore_list(&recorded, &owned).into_iter().map(|value| value.space).collect();
        assert_eq!(restored, vec!["S2".to_string()], "the picture on screen stays instead of an old still");
    }
}

#[cfg(test)]
#[path = "desktop_privacy_tests.rs"]
mod privacy_tests;
