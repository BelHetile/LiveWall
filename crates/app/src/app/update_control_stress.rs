//! Independent state-machine regression for the actual update reservation.
//! Synthetic fact snapshots and wire requests only. No app, Sparkle, renderer,
//! real filesystem, native update or application lifecycle is invoked.
use std::collections::BTreeSet;

use proto::Request;
use uuid::Uuid;

use super::{ReadinessFacts, UpdateControl, UpdateReadiness, UpdateReservation, request_allowed};

const DEFAULT_SEED: u32 = 0xc179_b621;
const STEPS: usize = 2048;

struct Rng(u32);

impl Rng {
    fn choose(&mut self, len: usize) -> usize {
        assert!(len > 0);
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        usize::try_from(self.0).unwrap() % len
    }
}

fn seed() -> u32 {
    let seed = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(seed, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("update reservation property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

// Independent 8-state truth table indexed by recovery, dirty and jobs bits.
const EXPECTED: [UpdateReadiness; 8] = [
    UpdateReadiness::Ready,
    UpdateReadiness::Busy,
    UpdateReadiness::Unsaved,
    UpdateReadiness::Unsaved,
    UpdateReadiness::Recovery,
    UpdateReadiness::Recovery,
    UpdateReadiness::Recovery,
    UpdateReadiness::Recovery,
];

fn facts(mask: usize) -> ReadinessFacts {
    ReadinessFacts { recovery: mask & 4 != 0, dirty: mask & 2 != 0, critical_jobs: mask & 1 != 0 }
}

#[derive(Default)]
struct Oracle {
    active: Option<UpdateReservation>,
    issued: Vec<UpdateReservation>,
}

impl Oracle {
    fn reserve(&mut self, control: &mut UpdateControl, mask: usize) {
        let expected = if self.active.is_some() { UpdateReadiness::Busy } else { EXPECTED[mask] };
        let observed = control.reserve(facts(mask));
        if expected == UpdateReadiness::Ready {
            let token = observed.expect("clean unreserved install should obtain generation");
            assert!(!self.issued.contains(&token), "generation must not be reused");
            self.issued.push(token);
            self.active = Some(token);
        } else {
            assert_eq!(observed, Err(expected));
        }
    }

    fn release(&mut self, control: &mut UpdateControl, token: UpdateReservation) {
        let expected = self.active == Some(token);
        assert_eq!(control.release(token), expected);
        if expected {
            self.active = None;
        }
    }

    fn check(&self, control: &UpdateControl, mask: usize, token: UpdateReservation) {
        assert_eq!(control.ready(token, facts(mask)), self.active == Some(token) && mask == 0);
        assert_eq!(control.active(), self.active.is_some());
        assert_eq!(
            control.readiness(facts(mask)),
            if self.active.is_some() { UpdateReadiness::Busy } else { EXPECTED[mask] }
        );
    }

    fn all_facts(&self, control: &UpdateControl, old: UpdateReservation) {
        // Each observation is read-only. Changed persistence/job facts may
        // invalidate final Install without dropping its generation or
        // releasing a prepared helper/terminal action.
        for mask in 0..8 {
            self.check(control, mask, old);
            if let Some(active) = self.active {
                self.check(control, mask, active);
            }
        }
        assert_eq!(control.active, self.active);
    }
}

#[test]
fn seeded_update_reservation_changes_precedence_and_stale_terminal_ownership() {
    let mut rng = Rng(seed());
    let mut control = UpdateControl::default();
    let mut oracle = Oracle::default();
    let never_issued = UpdateReservation(Uuid::nil());
    // Exhaustive idle matrix and a forced exact same-state ABA prelude.
    for mask in 1..8 {
        oracle.reserve(&mut control, mask);
        oracle.all_facts(&control, never_issued);
    }
    oracle.reserve(&mut control, 0);
    let first = oracle.active.unwrap();
    oracle.all_facts(&control, never_issued);
    oracle.release(&mut control, first);
    oracle.reserve(&mut control, 0);
    let second = oracle.active.unwrap();
    oracle.release(&mut control, first);
    oracle.all_facts(&control, first);
    assert_eq!(oracle.active, Some(second));
    for step in 0..STEPS {
        let mask = rng.choose(8);
        let historical = oracle.issued[rng.choose(oracle.issued.len())];
        let current_or_foreign = oracle.active.unwrap_or(never_issued);
        match step % 8 {
            0 => oracle.reserve(&mut control, 0),
            1 => oracle.reserve(&mut control, mask),
            2 => oracle.check(&control, mask, current_or_foreign),
            3 => oracle.release(&mut control, historical),
            4 => oracle.release(&mut control, never_issued),
            5 => oracle.check(&control, mask, historical),
            6 => oracle.release(&mut control, current_or_foreign),
            _ => oracle.all_facts(&control, historical),
        }
        oracle.all_facts(&control, historical);
        assert_eq!(control.active, oracle.active, "reservation state diverged at step {step}");
    }
    if let Some(active) = oracle.active {
        oracle.release(&mut control, active);
    }
    for old in oracle.issued.iter().copied() {
        assert!(!control.release(old));
        assert!(!control.ready(old, facts(0)));
    }
    assert!(oracle.issued.len() > 64);
    assert_eq!(control.readiness(facts(0)), UpdateReadiness::Ready);
}

// Exhaustive match makes any added wire request require an explicit policy
// decision in this test. The actual implementation is deny-by-default.
fn oracle_allows(request: &Request) -> bool {
    match request {
        Request::Status
        | Request::Current
        | Request::Quit
        | Request::Spaces
        | Request::Windows
        | Request::Desktop
        | Request::Rules
        | Request::LibraryList
        | Request::PersistenceGet
        | Request::StorageGet
        | Request::PlaylistList
        | Request::Lock
        | Request::SettingsGet
        | Request::HotkeysGet
        | Request::LoginItemGet
        | Request::Menu
        | Request::DownloadStatus { .. }
        | Request::Downloads
        | Request::OptimizeStatus { .. }
        | Request::Properties { .. } => true,
        Request::Pause
        | Request::Resume
        | Request::TogglePause
        | Request::Mute
        | Request::Unmute
        | Request::Next { .. }
        | Request::Previous { .. }
        | Request::Random { .. }
        | Request::LibraryAdd { .. }
        | Request::LibraryRemove { .. }
        | Request::LibraryRename { .. }
        | Request::LibraryMove { .. }
        | Request::LibraryMakeManaged { .. }
        | Request::LibraryRelink { .. }
        | Request::PersistenceRetry
        | Request::StoragePlan { .. }
        | Request::StorageMigrate { .. }
        | Request::StorageCancel { .. }
        | Request::PlaylistCreate { .. }
        | Request::PlaylistUpdate { .. }
        | Request::PlaylistDelete { .. }
        | Request::PlaylistAssign { .. }
        | Request::FolderCreate { .. }
        | Request::FolderRename { .. }
        | Request::FolderDelete { .. }
        | Request::FolderLock { .. }
        | Request::LockFollowDesktop
        | Request::ApplyBoth { .. }
        | Request::Apply { .. }
        | Request::SetGeometry { .. }
        | Request::SetItem { .. }
        | Request::SettingsSet { .. }
        | Request::HotkeysSet { .. }
        | Request::LoginItemSet { .. }
        | Request::Tools
        | Request::ToolsInstall { .. }
        | Request::Probe { .. }
        | Request::Download { .. }
        | Request::DownloadCancel { .. }
        | Request::Optimize { .. }
        | Request::OptimizeCancel { .. }
        | Request::Rotate { .. }
        | Request::FolderIcon { .. }
        | Request::ItemHotkey { .. }
        | Request::SetProperty { .. }
        | Request::WorkshopSearch { .. }
        | Request::WorkshopDownload { .. }
        | Request::WorkshopFiles { .. }
        | Request::WorkshopSignOut => false,
    }
}

const READ_ONLY: &[&str] = &[
    r#"{"cmd":"status"}"#,
    r#"{"cmd":"current"}"#,
    r#"{"cmd":"quit"}"#,
    r#"{"cmd":"spaces"}"#,
    r#"{"cmd":"windows"}"#,
    r#"{"cmd":"desktop"}"#,
    r#"{"cmd":"rules"}"#,
    r#"{"cmd":"library-list"}"#,
    r#"{"cmd":"persistence-get"}"#,
    r#"{"cmd":"storage-get"}"#,
    r#"{"cmd":"playlist-list"}"#,
    r#"{"cmd":"lock"}"#,
    r#"{"cmd":"settings-get"}"#,
    r#"{"cmd":"hotkeys-get"}"#,
    r#"{"cmd":"login-item-get"}"#,
    r#"{"cmd":"menu"}"#,
    r#"{"cmd":"download-status","id":"fixture"}"#,
    r#"{"cmd":"downloads"}"#,
    r#"{"cmd":"optimize-status","id":"fixture"}"#,
    r#"{"cmd":"properties","item":"fixture"}"#,
];

const MUTATING_OR_WORK: &[&str] = &[
    r#"{"cmd":"pause"}"#,
    r#"{"cmd":"resume"}"#,
    r#"{"cmd":"toggle-pause"}"#,
    r#"{"cmd":"mute"}"#,
    r#"{"cmd":"unmute"}"#,
    r#"{"cmd":"next"}"#,
    r#"{"cmd":"previous"}"#,
    r#"{"cmd":"random"}"#,
    r#"{"cmd":"library-add","paths":["/fixture/a.png"],"folder":null}"#,
    r#"{"cmd":"library-remove","ids":["fixture"]}"#,
    r#"{"cmd":"library-rename","id":"fixture","title":"Fixture"}"#,
    r#"{"cmd":"library-move","ids":["fixture"],"folder":"fixture-folder"}"#,
    r#"{"cmd":"library-make-managed","id":"fixture","consent":true}"#,
    r#"{"cmd":"library-relink","id":"fixture","path":"/fixture/b.png"}"#,
    r#"{"cmd":"persistence-retry"}"#,
    r#"{"cmd":"storage-plan","parent":"/fixture"}"#,
    r#"{"cmd":"storage-migrate","plan":"fixture","consent":true}"#,
    r#"{"cmd":"storage-cancel","plan":"fixture"}"#,
    r#"{"cmd":"playlist-create","name":"Fixture","items":["fixture"]}"#,
    r#"{"cmd":"playlist-update","id":"fixture","name":"Fixture"}"#,
    r#"{"cmd":"playlist-delete","id":"fixture"}"#,
    r#"{"cmd":"playlist-assign","target":"default","playlist":"fixture"}"#,
    r#"{"cmd":"folder-create","name":"Fixture"}"#,
    r#"{"cmd":"folder-rename","id":"fixture","name":"Fixture"}"#,
    r#"{"cmd":"folder-delete","id":"fixture"}"#,
    r#"{"cmd":"folder-lock","id":"fixture","locked":true}"#,
    r#"{"cmd":"lock-follow-desktop"}"#,
    r#"{"cmd":"apply-both","item":"fixture","target":"default"}"#,
    r#"{"cmd":"apply","item":"fixture","target":"default"}"#,
    r#"{"cmd":"set-geometry","item":"fixture","mode":"custom","geometry":{"x":0.0,"y":0.0,"zoom":1.0}}"#,
    r#"{"cmd":"set-item","item":"fixture","volume":0.5}"#,
    r#"{"cmd":"settings-set","patch":{"muted":true}}"#,
    r#"{"cmd":"hotkeys-set","action":"toggle-pause","combo":null}"#,
    r#"{"cmd":"login-item-set","enabled":false}"#,
    r#"{"cmd":"tools"}"#,
    r#"{"cmd":"tools-install","tool":"ffmpeg","consent":true}"#,
    r#"{"cmd":"probe","path":"/fixture/b.png"}"#,
    r#"{"cmd":"download","url":"https://example.invalid/fixture","consent":true}"#,
    r#"{"cmd":"download-cancel","id":"fixture"}"#,
    r#"{"cmd":"optimize","id":"fixture"}"#,
    r#"{"cmd":"optimize-cancel","id":"fixture"}"#,
    r#"{"cmd":"rotate","id":"fixture","turns":1}"#,
    r#"{"cmd":"folder-icon","id":"fixture","icon":null}"#,
    r#"{"cmd":"item-hotkey","item":"fixture","combo":null}"#,
    r#"{"cmd":"set-property","item":"fixture","name":"speed","value":2}"#,
    r#"{"cmd":"workshop-search","text":"fixture"}"#,
    r#"{"cmd":"workshop-download","item":"fixture","consent":true}"#,
    r#"{"cmd":"workshop-files","consent":true}"#,
    r#"{"cmd":"workshop-sign-out"}"#,
];

#[test]
fn update_reservation_exact_wire_policy_denies_mutations_jobs_and_retry() {
    let mut commands = BTreeSet::new();
    for (fixtures, allowed) in [(READ_ONLY, true), (MUTATING_OR_WORK, false)] {
        for wire in fixtures {
            let request: Request = serde_json::from_str(wire).expect("actual wire variant");
            let value = serde_json::to_value(&request).unwrap();
            let command = value["cmd"].as_str().unwrap();
            assert!(commands.insert(command.to_owned()), "duplicate command {command}");
            assert_eq!(oracle_allows(&request), allowed, "fixture policy {command}");
            assert_eq!(request_allowed(&request), allowed, "actual reservation policy {command}");
        }
    }
    assert_eq!(commands.len(), READ_ONLY.len() + MUTATING_OR_WORK.len());
}

#[test]
fn reopened_install_marker_never_grants_new_generation_or_terminal_release() {
    // Actual durable marker encoding/ownership and publication faults have
    // separate temp control-root fixtures. This independent runtime oracle
    // exercises unresolved authority after loading valid markers. A new
    // process/build by itself never proves the old installer terminal.
    let owner = Uuid::from_u128(42);
    let mut previous = UpdateReservation(Uuid::nil());
    for build in 1..=256u64 {
        let marker =
            crate::control::InstallMarker::new(owner, Uuid::from_u128(u128::from(build + 100)), build, build + 1);
        assert!(marker.valid_for(owner));
        let current = UpdateReservation(marker.generation);
        let mut state = UpdateControl::reopened(Some(marker));
        for mask in 0..8 {
            assert!(state.active());
            assert_eq!(state.readiness(facts(mask)), UpdateReadiness::Busy);
            assert_eq!(state.reserve(facts(mask)), Err(UpdateReadiness::Busy));
            assert!(!state.ready(current, facts(mask)));
            assert!(!state.ready(previous, facts(mask)));
            assert!(!state.release(current));
            assert!(!state.release(previous));
            assert_eq!(state.marker, Some(marker));
        }
        previous = current;
    }
    let mut clean = UpdateControl::reopened(None);
    let new = clean.reserve(facts(0)).unwrap();
    assert!(clean.ready(new, facts(0)));
    assert!(!clean.release(previous));
    assert!(clean.release(new));
}
