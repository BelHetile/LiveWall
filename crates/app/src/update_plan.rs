//! The decisions of an update, without `AppKit` and Sparkle.
//!
//! Nothing is reserved while an update is offered and downloaded. When Sparkle has checked it and is ready to install,
//! `LiveWall` holds back changes, writes [`InstallMarker`] and lets Sparkle go on. The next start removes the marker,
//! whatever became of the update.
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How long a start waits for a helper of Sparkle that is still at work.
pub(crate) const HELPER_PATIENCE: Duration = Duration::from_mins(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateIdentity {
    pub from_build: u64,
    pub target_build: u64,
    pub from_cdhash: [u8; 20],
    pub target_cdhash: [u8; 20],
    pub from_executable: [u8; 32],
    pub target_executable: [u8; 32],
}

impl UpdateIdentity {
    pub(crate) fn valid(self) -> bool {
        self.from_build > 0
            && self.target_build > self.from_build
            && self.from_cdhash != [0; 20]
            && self.target_cdhash != [0; 20]
            && self.from_cdhash != self.target_cdhash
            && self.from_executable != [0; 32]
            && self.target_executable != [0; 32]
            && self.from_executable != self.target_executable
    }

    pub(crate) fn installed(self, running: RunningApp) -> bool {
        running
            == RunningApp { build: self.target_build, cdhash: self.target_cdhash, executable: self.target_executable }
    }
}

/// The app that runs now, with a valid signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RunningApp {
    pub build: u64,
    pub cdhash: [u8; 20],
    pub executable: [u8; 32],
}

/// What the file `update-installation.json` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InstallMarker {
    pub identity: UpdateIdentity,
}

/// What a start finds on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LastUpdate {
    None,
    Recorded(InstallMarker),
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AtStart {
    /// The new version runs.
    Installed,
    /// The update did not take place, or another version was put there by hand.
    Over,
    /// A helper of Sparkle may still replace the app.
    Wait,
}

/// What to do about the last update at start. `running` is nothing when the signature of the app cannot be checked. Every answer leads to a start without the marker.
pub(crate) fn at_start(last: LastUpdate, running: Option<RunningApp>, helper_alive: bool, waited: Duration) -> AtStart {
    let installed = |marker: InstallMarker| running.is_some_and(|running| marker.identity.installed(running));
    if matches!(last, LastUpdate::Recorded(marker) if installed(marker)) {
        AtStart::Installed
    } else if last != LastUpdate::None && helper_alive && waited < HELPER_PATIENCE {
        AtStart::Wait
    } else {
        AtStart::Over
    }
}

/// Whether an executable is the helper of Sparkle that installs updates of this very app. Sparkle starts `Autoupdate`
/// from the app and `Updater` from a copy in the caches of the app.
pub(crate) fn is_helper(executable: &Path, app: &Path, bundle_id: &str) -> bool {
    if !executable.file_name().is_some_and(|name| name == "Autoupdate" || name == "Updater") {
        return false;
    }
    let cache = Path::new(bundle_id).join("org.sparkle-project.Sparkle");
    let parts: Vec<_> = executable.components().collect();
    let cache: Vec<_> = cache.components().collect();
    executable.starts_with(app) || parts.windows(cache.len()).any(|window| window == cache)
}

/// Validation of a signed offer and consent to install it are different events.
/// Sparkle can resume a prepared download without presenting its offer again.
#[derive(Debug, Default)]
pub(crate) struct OfferConsent {
    generation: u64,
    offer: Option<UpdateIdentity>,
    approved: bool,
}

impl OfferConsent {
    pub(crate) fn replace(&mut self, offer: Option<UpdateIdentity>) {
        self.generation = self.generation.wrapping_add(1);
        self.offer = offer;
        self.approved = false;
    }

    pub(crate) fn presented(&self, identity: UpdateIdentity) -> Option<u64> {
        (self.offer == Some(identity)).then_some(self.generation)
    }

    pub(crate) fn approve(&mut self, generation: u64) -> bool {
        if self.offer.is_none() || self.generation != generation {
            return false;
        }
        self.approved = true;
        true
    }

    pub(crate) fn authorized(&self) -> Option<UpdateIdentity> {
        self.offer.filter(|_| self.approved)
    }
}

/// One check for updates at a time, and what is held back for it. An answer to an earlier check changes nothing.
#[derive(Debug)]
pub(crate) struct Flow<T> {
    generation: u64,
    active: bool,
    held: Option<T>,
}

impl<T> Default for Flow<T> {
    fn default() -> Self {
        Self { generation: 0, active: false, held: None }
    }
}

impl<T> Flow<T> {
    /// Returns what an earlier check still held.
    #[must_use]
    pub(crate) fn begin(&mut self) -> Option<T> {
        self.generation += 1;
        self.active = true;
        self.held.take()
    }

    pub(crate) fn generation(&self) -> Option<u64> {
        self.active.then_some(self.generation)
    }

    pub(crate) fn current(&self, generation: u64) -> bool {
        self.generation() == Some(generation)
    }

    pub(crate) fn hold(&mut self, held: T) {
        self.held = Some(held);
    }

    /// The check is over, whatever its result. Returns what has to be released.
    #[must_use]
    pub(crate) fn finish(&mut self) -> Option<T> {
        self.active = false;
        self.held.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "/Applications/LiveWall.app";
    const ID: &str = "io.github.belhetile.livewall";

    fn marker() -> InstallMarker {
        InstallMarker {
            identity: UpdateIdentity {
                from_build: 400,
                target_build: 401,
                from_cdhash: [1; 20],
                target_cdhash: [2; 20],
                from_executable: [3; 32],
                target_executable: [4; 32],
            },
        }
    }

    const SOURCE: RunningApp = RunningApp { build: 400, cdhash: [1; 20], executable: [3; 32] };
    const TARGET: RunningApp = RunningApp { build: 401, cdhash: [2; 20], executable: [4; 32] };

    #[test]
    fn generated_update_callbacks_obey_consent_and_release_every_hold() {
        let seed: u32 = std::env::var("LIVEWALL_QA_SEED")
            .map_or(Ok(0xd67a_139b), |s| s.parse())
            .expect("LIVEWALL_QA_SEED must be a decimal u32");
        eprintln!("updater: LIVEWALL_QA_SEED={seed}");
        let mut rng = seed;
        let mut next = || {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rng >> 16
        };

        // The oracle uses the event index of each presentation, not the implementation's generation.
        let mut state = OfferConsent::default();
        let mut flow = Flow::default();
        let mut offered = None;
        let mut approved = None;
        let mut ticket = None;
        let mut held = None;
        let mut active = false;
        let mut grants = 0;
        for step in 0..8192 {
            match next() % 10 {
                0 => {
                    assert_eq!(flow.begin(), held.take(), "begin: {seed}/{step}");
                    state.replace(None);
                    offered = None;
                    approved = None;
                    active = true;
                }
                1..=3 if active && held.is_none() => {
                    let facts = UpdateIdentity { target_build: 399 + u64::from(next() % 5), ..marker().identity };
                    offered = (facts.target_build > SOURCE.build).then_some((step, facts));
                    approved = None;
                    state.replace(facts.valid().then_some(facts));
                    // Sometimes an older dialog remains queued even as the offer changes.
                    if next() % 3 != 0 {
                        ticket = state.presented(facts).map(|id| (step, id));
                    }
                }
                4 => {
                    if let Some((presented, id)) = ticket {
                        let current = offered.filter(|(seq, _)| *seq == presented);
                        assert_eq!(state.approve(id), current.is_some(), "accept: {seed}/{step}");
                        if let Some((_, identity)) = current {
                            approved = Some(identity);
                        }
                    }
                }
                5 => {
                    // A finished download may request installation without ever showing a dialog.
                    assert_eq!(state.authorized(), approved, "download: {seed}/{step}");
                    if let Some(identity) = state.authorized() {
                        assert!(active && held.is_none(), "unexpected grant: {seed}/{step}");
                        grants += 1;
                        flow.hold(identity);
                        held = Some(identity);
                        state.replace(None);
                        offered = None;
                        approved = None;
                    }
                }
                6 | 7 => {
                    // Cancellation, failed transfer or ordinary finish must release exactly once.
                    assert_eq!(flow.finish(), held.take(), "cancel: {seed}/{step}");
                    active = false;
                    state.replace(None);
                    offered = None;
                    approved = None;
                }
                8 => {
                    let last =
                        held.map_or(LastUpdate::None, |identity| LastUpdate::Recorded(InstallMarker { identity }));
                    let running = if next() % 2 == 0 { Some(SOURCE) } else { Some(TARGET) };
                    let helper = next() % 2 == 0;
                    let installed =
                        held.is_some_and(|identity| running == Some(TARGET) && identity.target_build == TARGET.build);
                    let expected = if installed {
                        AtStart::Installed
                    } else if held.is_some() && helper {
                        AtStart::Wait
                    } else {
                        AtStart::Over
                    };
                    assert_eq!(at_start(last, running, helper, Duration::ZERO), expected, "restart: {seed}/{step}");
                    assert_ne!(
                        at_start(last, running, helper, HELPER_PATIENCE),
                        AtStart::Wait,
                        "timeout: {seed}/{step}"
                    );
                    flow = Flow::default();
                    state = OfferConsent::default();
                    held = None;
                    active = false;
                    offered = None;
                    approved = None;
                    ticket = None;
                }
                _ => {}
            }
            assert_eq!(state.authorized(), approved, "offer: {seed}/{step}");
            assert_eq!(flow.generation().is_some(), active, "flow: {seed}/{step}");
        }
        assert!(grants > 0, "no completed update in seed {seed}");
        assert_eq!(flow.finish(), held);
        assert_eq!(flow.finish(), None);
    }

    #[test]
    fn only_a_current_explicitly_accepted_offer_can_reserve_installation() {
        let first = marker().identity;
        let second = UpdateIdentity { target_build: 402, ..first };
        let mut consent = OfferConsent::default();
        assert_eq!(consent.authorized(), None);
        consent.replace(Some(first));
        assert_eq!(consent.authorized(), None, "validation is not consent");
        let old = consent.presented(first).unwrap();
        assert_eq!(consent.presented(second), None);
        consent.replace(Some(second));
        assert!(!consent.approve(old), "stale dialog");
        let current = consent.presented(second).unwrap();
        assert!(consent.approve(current));
        assert_eq!(consent.authorized(), Some(second));
        consent.replace(Some(second));
        assert_eq!(consent.authorized(), None, "a repeated offer needs fresh consent");
        assert!(!consent.approve(current));
        consent.replace(None);
        assert_eq!(consent.authorized(), None);
    }

    #[test]
    fn the_new_version_starts_at_once_even_while_the_helper_finishes() {
        for helper in [false, true] {
            assert_eq!(
                at_start(LastUpdate::Recorded(marker()), Some(TARGET), helper, Duration::ZERO),
                AtStart::Installed
            );
        }
    }

    #[test]
    fn an_update_that_did_not_take_place_is_over_unless_a_helper_is_at_work() {
        let by_hand = RunningApp { build: 402, cdhash: [7; 20], executable: [8; 32] };
        let resigned = RunningApp { cdhash: [9; 20], ..TARGET };
        for running in [Some(SOURCE), Some(by_hand), Some(resigned), None] {
            assert_eq!(at_start(LastUpdate::Recorded(marker()), running, false, Duration::ZERO), AtStart::Over);
            assert_eq!(at_start(LastUpdate::Recorded(marker()), running, true, Duration::ZERO), AtStart::Wait);
        }
    }

    #[test]
    fn an_unreadable_marker_and_a_helper_that_never_ends_do_not_stop_livewall() {
        for running in [Some(SOURCE), Some(TARGET), None] {
            assert_eq!(at_start(LastUpdate::Unreadable, running, false, Duration::ZERO), AtStart::Over);
            assert_eq!(at_start(LastUpdate::None, running, true, Duration::ZERO), AtStart::Over);
            for last in [LastUpdate::Unreadable, LastUpdate::Recorded(marker())] {
                assert_ne!(at_start(last, running, true, HELPER_PATIENCE), AtStart::Wait);
            }
        }
    }

    #[test]
    fn the_marker_survives_the_disk_and_versions_that_write_more() {
        let mut wire = serde_json::to_value(marker()).unwrap();
        assert_eq!(serde_json::from_value::<InstallMarker>(wire.clone()).unwrap(), marker());
        wire["schema"] = 9.into();
        assert_eq!(serde_json::from_value::<InstallMarker>(wire).unwrap(), marker());
    }

    #[test]
    fn an_identity_needs_a_newer_build_and_different_hashes() {
        let good = marker().identity;
        assert!(good.valid());
        for bad in [
            UpdateIdentity { from_build: 0, ..good },
            UpdateIdentity { target_build: 400, ..good },
            UpdateIdentity { target_cdhash: [1; 20], ..good },
            UpdateIdentity { target_cdhash: [0; 20], ..good },
            UpdateIdentity { target_executable: [3; 32], ..good },
            UpdateIdentity { from_executable: [0; 32], ..good },
        ] {
            assert!(!bad.valid(), "{bad:?}");
        }
    }

    #[test]
    fn only_the_helpers_of_this_app_count() {
        let helper = |path: &str| is_helper(Path::new(path), Path::new(APP), ID);
        assert!(helper("/Applications/LiveWall.app/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate"));
        assert!(helper(
            "/Users/me/Library/Caches/io.github.belhetile.livewall/org.sparkle-project.Sparkle/Launcher/x/Updater.app/Contents/MacOS/Updater"
        ));
        for other in [
            "/Applications/LiveWall.app/Contents/MacOS/LiveWall",
            "/Applications/Other.app/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate",
            "/Applications/LiveWall.app.old/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate",
            "/Users/me/Library/Caches/com.example.other/org.sparkle-project.Sparkle/Launcher/x/Updater.app/Contents/MacOS/Updater",
        ] {
            assert!(!helper(other), "{other}");
        }
    }

    #[test]
    fn a_check_ends_with_nothing_held_and_old_answers_change_nothing() {
        let mut flow = Flow::default();
        assert_eq!(flow.generation(), None);
        assert_eq!(flow.begin(), None);
        let first = flow.generation().unwrap();
        flow.hold(1);
        assert!(flow.current(first));
        assert_eq!(flow.finish(), Some(1));
        assert_eq!(flow.finish(), None);
        assert!(!flow.current(first));
        assert_eq!(flow.begin(), None);
        assert!(!flow.current(first));
        flow.hold(2);
        assert_eq!(flow.begin(), Some(2), "an abandoned check gives its hold back");
    }
}
