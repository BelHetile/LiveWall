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
        | Request::StaticBaselineStatus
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
        | Request::DirectAssignmentTargets { .. }
        | Request::DirectAssignment { .. }
        | Request::StaticBaselinePlan { .. }
        | Request::StaticBaselineApply { .. }
        | Request::StaticBaselineRestore { .. }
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

pub(in crate::app) const READ_ONLY: &[&str] = &[
    r#"{"cmd":"status"}"#,
    r#"{"cmd":"current"}"#,
    r#"{"cmd":"quit"}"#,
    r#"{"cmd":"spaces"}"#,
    r#"{"cmd":"windows"}"#,
    r#"{"cmd":"desktop"}"#,
    r#"{"cmd":"rules"}"#,
    r#"{"cmd":"library-list"}"#,
    r#"{"cmd":"persistence-get"}"#,
    r#"{"cmd":"static-baseline-status"}"#,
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

pub(in crate::app) const MUTATING_OR_WORK: &[&str] = &[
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
    r#"{"cmd":"direct-assignment-targets"}"#,
    r#"{"cmd":"direct-assignment","item":null,"ticket":{"target":{"display":{"display":"00000000-0000-4000-8000-000000000001"}},"observation":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","assignment-revision":"00000000-0000-4000-8000-000000000002"},"source-revision":null}"#,
    r#"{"cmd":"static-baseline-plan","item":"fixture"}"#,
    r#"{"cmd":"static-baseline-apply","item":"fixture","proof":"fixture-token","consent":true}"#,
    r#"{"cmd":"static-baseline-restore","consent":true}"#,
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
fn static_baseline_native_routes_cannot_escape_update_or_privacy_recovery_fences() {
    for (wire, update_read_only) in [
        (r#"{"cmd":"static-baseline-status"}"#, true),
        (r#"{"cmd":"static-baseline-plan","item":"fixture"}"#, false),
        (r#"{"cmd":"static-baseline-apply","item":"fixture","proof":"fixture-token"}"#, false),
        (r#"{"cmd":"static-baseline-apply","item":"fixture","proof":"fixture-token","consent":true}"#, false),
        (r#"{"cmd":"static-baseline-restore"}"#, false),
        (r#"{"cmd":"static-baseline-restore","consent":true}"#, false),
    ] {
        let request: Request = serde_json::from_str(wire).unwrap();
        assert_eq!(request_allowed(&request), update_read_only);
        assert!(!request.allowed_during_privacy_recovery());
    }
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

// Schema-2 exact-target proof is a distinct capability from the ordinary
// runtime reservation. These fixtures never call App completion or touch
// durable files. The actual ControlLock writer/restart fixtures cover IO.
#[derive(Clone, Copy)]
struct TargetObservation {
    owner: Uuid,
    binding: crate::control::StagingBinding,
    build: u64,
    cdhash: [u8; 20],
    executable: [u8; 32],
    documents: crate::control::UpdateDocuments,
}

impl TargetObservation {
    fn matches(self, marker: &crate::control::InstallMarker) -> bool {
        marker.matches_target(self.owner, self.binding, self.build, self.cdhash, self.executable, self.documents)
    }

    fn mismatch(self, field: usize, identity: crate::control::UpdateIdentity) -> Self {
        let mut next = self;
        match field {
            0 => next.owner = Uuid::nil(),
            1 => next.build = identity.from_build,
            2 => next.cdhash = identity.from_cdhash,
            3 => next.executable = identity.from_executable,
            4 => next.binding.nonce[0] ^= 1,
            5 => next.binding.root_dev ^= 1,
            6 => next.binding.root_ino ^= 1,
            7 => next.binding.data_dev ^= 1,
            8 => next.binding.data_ino ^= 1,
            9 => next.binding.sources_dev ^= 1,
            10 => next.binding.sources_ino ^= 1,
            11 => next.binding.key_sha256[0] ^= 1,
            12 => next.binding.feed_sha256[0] ^= 1,
            13 => next.documents.library[0] ^= 1,
            14 => next.documents.settings = next.documents.settings.is_none().then_some([7; 32]),
            _ => {
                let mut digest = next.documents.settings.unwrap_or([5; 32]);
                digest[0] ^= 1;
                next.documents.settings = Some(digest);
            }
        }
        next
    }
}

fn target_fixture(
    seed: u32,
    at: usize,
    rng: &mut Rng,
) -> (crate::control::InstallMarker, TargetObservation, crate::control::UpdateIdentity) {
    use crate::control::{InstallMarker, StagingBinding, UpdateDocuments, UpdateIdentity};
    let owner = Uuid::from_u128(u128::from(seed) + 1);
    let generation = Uuid::from_u128((u128::from(seed) << 64) | u128::try_from(at + 1).unwrap());
    let from = if at.is_multiple_of(9) { u64::MAX - 1 } else { u64::try_from(at + 1).unwrap() };
    let a = u8::try_from(1 + rng.choose(127)).unwrap();
    let b = a + 128;
    let identity = UpdateIdentity {
        from_build: from,
        target_build: from + 1,
        from_cdhash: [a; 20],
        target_cdhash: [b; 20],
        from_executable: [a; 32],
        target_executable: [b; 32],
    };
    let binding = StagingBinding {
        nonce: *generation.as_bytes(),
        root_dev: 11,
        root_ino: u64::try_from(at * 3 + 1).unwrap(),
        data_dev: 11,
        data_ino: u64::try_from(at * 3 + 2).unwrap(),
        sources_dev: 11,
        sources_ino: u64::try_from(at * 3 + 3).unwrap(),
        key_sha256: [a; 32],
        feed_sha256: [b; 32],
    };
    let documents = UpdateDocuments { library: [a; 32], settings: at.is_multiple_of(2).then_some([b; 32]) };
    let exact = TargetObservation {
        owner,
        binding,
        build: identity.target_build,
        cdhash: identity.target_cdhash,
        executable: identity.target_executable,
        documents,
    };
    (InstallMarker::with_staging(owner, generation, identity, binding, documents), exact, identity)
}

fn tamper_marker(mut marker: crate::control::InstallMarker, tick: usize) -> crate::control::InstallMarker {
    match tick % 16 {
        0 => marker.generation = Uuid::nil(),
        1 => marker.owner = Uuid::nil(),
        2 => marker.identity = None,
        3 => marker.staging = None,
        4 => marker.documents = None,
        5 => marker.from_build = 0,
        6 => marker.target_build = marker.from_build,
        7 => {
            let identity = marker.identity.as_mut().unwrap();
            identity.target_executable = identity.from_executable;
        }
        8 => {
            let identity = marker.identity.as_mut().unwrap();
            identity.target_cdhash = identity.from_cdhash;
        }
        9 => marker.staging.as_mut().unwrap().root_dev = 0,
        10 => {
            let binding = marker.staging.as_mut().unwrap();
            binding.data_ino = binding.root_ino;
        }
        11 => {
            let binding = marker.staging.as_mut().unwrap();
            binding.sources_ino = binding.data_ino;
        }
        12 => marker.staging.as_mut().unwrap().nonce = [0; 16],
        13 => marker.staging.as_mut().unwrap().key_sha256 = [0; 32],
        14 => marker.documents.as_mut().unwrap().library = [0; 32],
        _ => marker.documents.as_mut().unwrap().settings = Some([0; 32]),
    }
    marker
}

#[test]
fn seeded_exact_staging_target_proof_authorized_marker_and_reopen_generation() {
    use crate::control::InstallMarker;
    let seed = seed();
    let mut rng = Rng(seed);
    let mut previous = UpdateReservation(Uuid::nil());
    for at in 0..512 {
        let (reserved, exact, identity) = target_fixture(seed, at, &mut rng);
        assert!(reserved.valid_for(exact.owner));
        assert!(identity.valid());
        assert!(!exact.matches(&reserved), "reserved metadata alone must not authorize target recovery");
        let authorized = reserved.authorized().expect("exact schema-2 final authorization");
        assert!(authorized.final_authorized);
        assert!(authorized.authorized().is_none());
        assert!(exact.matches(&authorized));
        for field in 0..16 {
            assert!(!exact.mismatch(field, identity).matches(&authorized), "wrong target proof field {field}");
        }
        // Serializing/reopening preserves the actual authority fields, not
        // merely the higher build number.
        let restored: InstallMarker = serde_json::from_slice(&serde_json::to_vec(&authorized).unwrap()).unwrap();
        assert_eq!(restored, authorized);
        assert!(exact.matches(&restored));
        let bad = tamper_marker(reserved, at);
        assert!(!bad.valid_for(exact.owner));
        assert!(bad.authorized().is_none());
        assert!(!exact.matches(&bad));
        // A legacy v1 hold cannot be converted into a target proof. Even an
        // otherwise exact runtime token in a reopened marker may never clear
        // it; explicit new-product proof is a separate recovery operation.
        let legacy = InstallMarker::new(exact.owner, authorized.generation, identity.from_build, identity.target_build);
        assert!(legacy.authorized().is_none());
        assert!(!exact.matches(&legacy));
        let current = UpdateReservation(authorized.generation);
        let mut reopened = UpdateControl::reopened(Some(authorized));
        assert!(reopened.active());
        assert!(!reopened.ready(current, facts(0)));
        assert!(!reopened.release(current));
        assert!(!reopened.release(previous));
        assert_eq!(reopened.marker, Some(authorized));
        previous = current;
    }
}
