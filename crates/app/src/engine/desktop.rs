use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_foundation::NSTimer;
use serde::{Deserialize, Serialize};

use crate::app::Event;
use crate::platform::desktop as ffi;
use crate::platform::{cancel_timer, schedule_timer};
use crate::store;

const SWAP_VERSION: u32 = 1;
const VERIFY_INTERVAL: f64 = 0.1;
const VERIFY_TIMEOUT: Duration = Duration::from_secs(3);
const RESTORE_TIMEOUT: Duration = Duration::from_secs(2);
const RESTORE_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Copy)]
pub struct Protection<'a> {
    pub targets: &'a [Target],
    pub spaces: &'a [String],
    pub safe: &'a BTreeMap<String, String>,
    pub private_root: &'a Path,
    pub neutral: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    pub space: String,
    pub display_id: u32,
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

pub fn capture_targets(recorded: &BTreeMap<String, Original>, targets: &[Target]) -> Vec<Target> {
    return targets.iter().filter(|target| !recorded.contains_key(&target.space)).cloned().collect();
}

pub fn apply_targets(
    recorded: &BTreeMap<String, Original>,
    applied: &BTreeMap<String, String>,
    stills: &BTreeMap<String, String>,
    targets: &[Target],
) -> Vec<(Target, String)> {
    let mut plan = Vec::new();
    for target in targets {
        let surface = target.space.clone();
        if !recorded.contains_key(&surface) {
            continue;
        }
        let Some(still) = stills.get(&surface) else { continue };
        if applied.get(&surface) == Some(still) {
            continue;
        }
        plan.push((target.clone(), still.clone()));
    }
    return plan;
}

pub fn is_owned(original: &Original, owned: &[PathBuf]) -> bool {
    return original.url.as_deref().is_some_and(|url| owned.iter().any(|dir| Path::new(url).starts_with(dir)));
}

pub fn adopt_foreign(original: Original, recorded: &BTreeMap<String, Original>, owned: &[PathBuf]) -> Original {
    if !is_owned(&original, owned) {
        return original;
    }
    let donor = recorded
        .values()
        .filter(|candidate| !is_owned(candidate, owned))
        .min_by_key(|candidate| candidate.display_id != original.display_id);
    let Some(donor) = donor else {
        tracing::warn!(space = %original.space, "desktop picture is a LiveWall still and no other original is known");
        return original;
    };
    tracing::info!(space = %original.space, "desktop picture was a leftover LiveWall still; adopting another original");
    return Original { config: donor.config.clone(), url: donor.url.clone(), ..original };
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
    swap_path: PathBuf,
    owned: Vec<PathBuf>,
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
    pub fn new(swap_path: PathBuf, mode: Mode, owned: Vec<PathBuf>) -> Self {
        return Self {
            api: ffi::DesktopApi::load(),
            mode,
            swap_path,
            owned,
            recorded: BTreeMap::new(),
            applied: BTreeMap::new(),
            pending: BTreeMap::new(),
            deferred: BTreeMap::new(),
            verify_started: None,
            timer: None,
            locked: false,
            last_error: None,
        };
    }

    pub fn recover(&mut self, mtm: MainThreadMarker) {
        if !self.swap_path.exists() {
            return;
        }
        let (state, _) = store::load::<SwapState>(&self.swap_path);
        if state.surfaces.is_empty() {
            let _ = std::fs::remove_file(&self.swap_path);
            return;
        }
        tracing::info!(surfaces = state.surfaces.len(), "restoring desktop pictures from a previous run");
        self.mode = state.mode;
        self.recorded = state.surfaces;
        self.send_originals(mtm);
    }

    pub fn update(
        &mut self,
        mtm: MainThreadMarker,
        targets: &[Target],
        stills: &BTreeMap<String, String>,
        force: bool,
    ) {
        if force {
            self.recheck(targets);
        }
        self.capture(mtm, targets);
        self.apply(mtm, targets, stills);
        self.schedule();
    }

    // A picture that is set again is loaded again by the system, so only one that is no longer ours is.
    fn recheck(&mut self, targets: &[Target]) {
        if self.mode == Mode::Screen {
            // The picture of a screen is another one on every space.
            self.applied.clear();
            return;
        }
        let api = self.api;
        self.applied.retain(|space, still| {
            let display = targets.iter().find(|target| target.space == *space).map(|target| target.display_id);
            let config = display.and_then(|display| api.copy(display, space));
            return config.and_then(|config| ffi::image_path(&config)).as_ref() == Some(still);
        });
    }

    pub fn on_lock(&mut self) {
        self.locked = true;
    }

    pub fn settled(&self) -> bool {
        return self.pending.is_empty();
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
        self.locked = false;
        self.update(mtm, targets, stills, true);
    }

    fn capture(&mut self, mtm: MainThreadMarker, targets: &[Target]) {
        let needed = capture_targets(&self.recorded, targets);
        if needed.is_empty() {
            return;
        }
        let mut leftovers = Vec::new();
        for target in needed {
            let surface = target.space.clone();
            let original = match self.mode {
                Mode::PerSpace => match self.api.copy(target.display_id, &target.space) {
                    Some(config) => Original {
                        space: target.space.clone(),
                        display_id: target.display_id,
                        url: ffi::image_path(&config),
                        config: ffi::encode(&config),
                        taken_at: jiff::Timestamp::now(),
                    },
                    None => continue,
                },
                Mode::Screen => {
                    let url = ffi::screen_path(mtm, target.display_id);
                    Original {
                        space: target.space.clone(),
                        display_id: target.display_id,
                        url: url.clone(),
                        config: None,
                        taken_at: jiff::Timestamp::now(),
                    }
                }
            };
            if is_owned(&original, &self.owned) {
                leftovers.push(original);
                continue;
            }
            self.recorded.insert(surface, original);
        }
        for original in leftovers {
            let adopted = adopt_foreign(original, &self.recorded, &self.owned);
            self.recorded.insert(adopted.space.clone(), adopted);
        }
        self.persist();
    }

    fn apply(&mut self, mtm: MainThreadMarker, targets: &[Target], stills: &BTreeMap<String, String>) {
        if self.locked && self.mode == Mode::Screen {
            return;
        }
        self.deferred.retain(|surface, (_, still)| stills.get(surface) == Some(still));
        for (target, still) in apply_targets(&self.recorded, &self.applied, stills, targets) {
            let surface = target.space.clone();
            if self.pending.contains_key(&surface) {
                self.deferred.insert(surface, (target, still));
                continue;
            }
            self.send(mtm, &target, still);
        }
    }

    fn send(&mut self, mtm: MainThreadMarker, target: &Target, still: String) {
        match self.mode {
            Mode::PerSpace => {
                let config = ffi::still_config(&still);
                self.api.set(target.display_id, &config, &target.space);
            }
            Mode::Screen => {
                if let Err(error) = ffi::screen_set(mtm, target.display_id, &still) {
                    self.last_error = Some(error);
                    return;
                }
            }
        }
        let surface = target.space.clone();
        self.applied.insert(surface.clone(), still.clone());
        self.pending.insert(surface, Pending { display_id: target.display_id, space: target.space.clone(), still });
        self.verify_started = Some(Instant::now());
    }

    fn schedule(&mut self) {
        if self.pending.is_empty() || self.timer.is_some() {
            return;
        }
        self.timer = Some(schedule_timer(VERIFY_INTERVAL, true, || Event::DesktopVerify));
    }

    pub fn verify_tick(&mut self, mtm: MainThreadMarker) {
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
            tracing::info!("desktop picture takeover settled");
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
        self.stop_verify();
        self.send_originals(mtm);
        if let Err(error) = std::fs::remove_file(&self.swap_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "cannot remove swap state");
        }
        self.recorded.clear();
        self.applied.clear();
    }

    pub fn private_spaces(&self, root: &Path) -> impl Iterator<Item = &String> {
        let private = move |path: &str| Path::new(path).starts_with(root);
        return self
            .applied
            .iter()
            .filter(move |(_, still)| private(still))
            .map(|(space, _)| space)
            .chain(self.pending.iter().filter(move |(_, pending)| private(&pending.still)).map(|(space, _)| space))
            .chain(self.deferred.iter().filter(move |(_, (_, still))| private(still)).map(|(space, _)| space));
    }

    pub fn protect(&mut self, mtm: MainThreadMarker, protection: Protection<'_>) {
        let Protection { targets, spaces, safe, private_root, neutral } = protection;
        for space in spaces {
            let allowed = safe.get(space).map(String::as_str);
            // Never let a queued private takeover run after privacy has closed.
            if self.deferred.get(space).is_some_and(|(_, still)| Some(still.as_str()) != allowed) {
                self.deferred.remove(space);
            }
            if !needs_protected_revert(
                self.applied.get(space).map(String::as_str),
                self.pending.get(space).map(|pending| pending.still.as_str()),
                allowed.or(neutral),
            ) {
                continue;
            }

            // Immediately replace an unsafe in-flight request instead of deferring behind
            // it. Prefer a ready public replacement; otherwise restore the original.
            let target = targets.iter().find(|target| target.space == *space);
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
                        && original.url.as_deref().is_none_or(|url| !Path::new(url).starts_with(private_root))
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
            if let Some((path, target)) = neutral.zip(target)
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
        if let Some(pending) = self.pending.remove(&target.space) {
            self.applied.entry(target.space.clone()).or_insert(pending.still);
        }
        self.send(mtm, target, path.to_string());
        self.applied.get(&target.space).is_some_and(|actual| actual == path)
    }

    pub fn revert(&mut self, mtm: MainThreadMarker, spaces: &[String]) {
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

    fn send_originals(&self, mtm: MainThreadMarker) {
        let originals = restore_list(&self.recorded, &self.owned);
        for original in &originals {
            self.send_original(mtm, original);
        }
        self.await_restore(mtm, &originals);
    }

    fn send_original(&self, mtm: MainThreadMarker, original: &Original) -> bool {
        match self.mode {
            Mode::PerSpace => {
                let Some(encoded) = &original.config else { return false };
                let Some(config) = ffi::decode(encoded) else { return false };
                if ffi::is_empty(&config) {
                    tracing::warn!(space = %original.space, "skipping restore of an empty desktop picture config");
                    return false;
                }
                self.api.set(original.display_id, &config, &original.space);
                true
            }
            Mode::Screen => {
                original.url.as_deref().is_some_and(|url| ffi::screen_set(mtm, original.display_id, url).is_ok())
            }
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
        let Some(url) = &original.url else { return true };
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

    fn persist(&self) {
        let state = SwapState { v: SWAP_VERSION, mode: self.mode, surfaces: self.recorded.clone() };
        if let Err(error) = store::save(&self.swap_path, &state) {
            tracing::warn!(%error, "cannot save swap state");
        }
    }

    pub fn report(&self, mtm: MainThreadMarker, targets: &[Target]) -> DesktopReport {
        let mut surfaces = Vec::new();
        for target in targets {
            let surface = target.space.clone();
            let original = self.recorded.get(&surface);
            let current = match self.mode {
                Mode::PerSpace => {
                    self.api.copy(target.display_id, &target.space).and_then(|config| ffi::image_path(&config))
                }
                Mode::Screen => ffi::screen_path(mtm, target.display_id),
            };
            let owned = self.applied.contains_key(&surface);
            surfaces.push(SurfaceStatus {
                space: target.space.clone(),
                captured: original.is_some(),
                original_url: original.and_then(|value| value.url.clone()),
                taken_at: original.map(|value| value.taken_at),
                current,
                state: if owned { SurfaceState::Owned } else { SurfaceState::Idle },
            });
        }
        return DesktopReport {
            mode: self.mode,
            per_space_available: self.api.per_space(),
            locked: self.locked,
            error: self.last_error.clone(),
            surfaces,
        };
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SurfaceState {
    Idle,
    Owned,
}

#[derive(Debug, Serialize)]
pub struct SurfaceStatus {
    pub space: String,
    pub captured: bool,
    pub original_url: Option<String>,
    pub taken_at: Option<jiff::Timestamp>,
    pub current: Option<String>,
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
mod tests {
    use super::*;

    fn target(space: &str) -> Target {
        return Target { space: space.into(), display_id: 1 };
    }

    fn original(space: &str) -> Original {
        return Original {
            space: space.into(),
            display_id: 1,
            config: Some("x".into()),
            url: Some("/a.jpg".into()),
            taken_at: jiff::Timestamp::UNIX_EPOCH,
        };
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
    fn leftover_still_adopts_a_foreign_original() {
        let owned = vec![PathBuf::from("/data/Stills")];
        let recorded = BTreeMap::from([("S1".to_string(), original("S1"))]);
        let leftover =
            Original { url: Some("/data/Stills/abc.png".into()), config: Some("y".into()), ..original("S2") };
        let adopted = adopt_foreign(leftover, &recorded, &owned);
        assert_eq!(adopted.space, "S2");
        assert_eq!(adopted.url.as_deref(), Some("/a.jpg"));
        assert_eq!(adopted.config.as_deref(), Some("x"));
    }

    #[test]
    fn foreign_original_is_kept() {
        let owned = vec![PathBuf::from("/data/Stills")];
        let adopted = adopt_foreign(original("S2"), &BTreeMap::new(), &owned);
        assert_eq!(adopted, original("S2"));
    }

    #[test]
    fn leftover_without_donor_is_kept() {
        let owned = vec![PathBuf::from("/data/Stills")];
        let leftover = Original { url: Some("/data/Stills/abc.png".into()), ..original("S2") };
        let adopted = adopt_foreign(leftover.clone(), &BTreeMap::new(), &owned);
        assert_eq!(adopted, leftover);
    }

    #[test]
    fn capture_only_targets_not_already_recorded() {
        let recorded = BTreeMap::from([("S1".to_string(), original("S1"))]);
        let targets = [target("S1"), target("S2")];
        let needed = capture_targets(&recorded, &targets);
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
        let plan = apply_targets(&recorded, &applied, &stills, &targets);
        assert_eq!(plan, vec![(target("S2"), "/still2.png".to_string())]);
    }

    #[test]
    fn apply_retries_when_the_still_changes() {
        let recorded = BTreeMap::from([("S1".to_string(), original("S1"))]);
        let applied = BTreeMap::from([("S1".to_string(), "/old.png".to_string())]);
        let stills = BTreeMap::from([("S1".to_string(), "/new.png".to_string())]);
        let plan = apply_targets(&recorded, &applied, &stills, &[target("S1")]);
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
